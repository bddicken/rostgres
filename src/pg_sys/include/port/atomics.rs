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
//! * `pg_atomic_read_u32_impl` and `pg_atomic_write_u32_impl` are generic.h's
//!   plain read and store of `ptr->value` (no barrier), volatile accesses
//!   here.  So are `pg_atomic_init_u64_impl`, and `pg_atomic_read_u64_impl`
//!   and `pg_atomic_write_u64_impl` where the architecture's header defines
//!   PG_HAVE_8BYTE_SINGLE_COPY_ATOMICITY (arch-x86.h on x86-64, arch-arm.h
//!   on aarch64, arch-ppc.h on PowerPC); elsewhere generic.h makes them a
//!   compare-exchange with 0 and an exchange, both full-barrier.
//! * `pg_compiler_barrier_impl` is generic-gcc.h's empty asm with a memory
//!   clobber.  `pg_read_barrier_impl` and `pg_write_barrier_impl` are
//!   arch-x86.h's compiler barrier on x86, and elsewhere generic-gcc.h's
//!   compiler barrier followed by `__atomic_thread_fence(__ATOMIC_ACQUIRE)`
//!   or `(__ATOMIC_RELEASE)`, which `fence(Ordering::Acquire)` and
//!   `fence(Ordering::Release)` are.  On PowerPC arch-ppc.h makes both an
//!   `lwsync`, which is what either fence compiles to there.
//!
//! The 64-bit twins assume the platform has 64-bit atomics, as every
//! supported one does; PG_HAVE_ATOMIC_U64_SIMULATION (the spinlock fallback)
//! has no twin, and a target without them fails to compile.
//!
//! * `pg_read_barrier_impl` is arch-x86.h's `pg_compiler_barrier_impl()` on
//!   x86 and x86-64, and elsewhere generic-gcc.h's compiler barrier followed
//!   by `__atomic_thread_fence(__ATOMIC_ACQUIRE)`.  The compiler barrier, an
//!   empty asm with a "memory" clobber, is `compiler_fence(SeqCst)`.
//!
//! Only what ported files use so far is here.

use core::sync::atomic::{AtomicU32, Ordering};
#[allow(unused_imports)]
use core::sync::atomic::{AtomicU64, fence};

use crate::*;

/*
 * The flag's _impl functions.  On x86 and x86-64 they are arch-x86.h's,
 * where pg_atomic_flag holds a `volatile char`: test-and-set is a
 * `lock xchgb` of 1 (a full barrier, as a SeqCst swap is), and clear is a
 * compiler barrier followed by a plain store of 0.  Elsewhere they are
 * generic-gcc.h's, where the flag holds a `volatile int` when
 * HAVE_GCC__SYNC_INT32_TAS is defined (as it is on arm64 with gcc and
 * clang): test-and-set is `__sync_lock_test_and_set(&ptr->value, 1) == 0`,
 * an acquire swap, and clear is `__sync_lock_release(&ptr->value)`, a
 * release store of 0.  The unlocked test is generic-gcc.h's
 * `ptr->value == 0` on both, and init is clear.  A platform whose flag
 * holds a char without arch-x86.h does not compile.
 */

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[inline(always)]
unsafe fn pg_atomic_test_set_flag_impl(ptr: *mut pg_atomic_flag) -> bool {
    core::sync::atomic::AtomicI8::from_ptr(&raw mut (*ptr).value).swap(1, Ordering::SeqCst) == 0
}

#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
#[inline(always)]
unsafe fn pg_atomic_test_set_flag_impl(ptr: *mut pg_atomic_flag) -> bool {
    /* NB: only an acquire barrier, not a full one */
    /* some platform only support a 1 here */
    core::sync::atomic::AtomicI32::from_ptr(&raw mut (*ptr).value).swap(1, Ordering::Acquire) == 0
}

#[inline(always)]
unsafe fn pg_atomic_unlocked_test_flag_impl(ptr: *mut pg_atomic_flag) -> bool {
    core::ptr::read_volatile(&raw const (*ptr).value) == 0
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[inline(always)]
unsafe fn pg_atomic_clear_flag_impl(ptr: *mut pg_atomic_flag) {
    /*
     * On a TSO architecture like x86 it's sufficient to use a compiler
     * barrier to achieve release semantics.
     */
    core::sync::atomic::compiler_fence(Ordering::SeqCst);
    core::ptr::write_volatile(&raw mut (*ptr).value, 0);
}

#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
#[inline(always)]
unsafe fn pg_atomic_clear_flag_impl(ptr: *mut pg_atomic_flag) {
    core::sync::atomic::AtomicI32::from_ptr(&raw mut (*ptr).value).store(0, Ordering::Release);
}

/// pg_atomic_init_flag - initialize atomic flag.
///
/// No barrier semantics.
///
/// `pg_atomic_init_flag_impl` is generic-gcc.h's
/// `pg_atomic_clear_flag_impl(ptr)`.
#[inline(always)]
pub unsafe fn pg_atomic_init_flag(ptr: *mut pg_atomic_flag) {
    pg_atomic_clear_flag_impl(ptr);
}

/// pg_atomic_test_set_flag - TAS()
///
/// Returns true if the flag has successfully been set, false otherwise.
///
/// Acquire (including read barrier) semantics.
#[inline(always)]
pub unsafe fn pg_atomic_test_set_flag(ptr: *mut pg_atomic_flag) -> bool {
    pg_atomic_test_set_flag_impl(ptr)
}

/// pg_atomic_unlocked_test_flag - Check if the lock is free
///
/// Returns true if the flag currently is not set, false otherwise.
///
/// No barrier semantics.
#[inline(always)]
pub unsafe fn pg_atomic_unlocked_test_flag(ptr: *mut pg_atomic_flag) -> bool {
    pg_atomic_unlocked_test_flag_impl(ptr)
}

/// pg_atomic_clear_flag - release lock set by TAS()
///
/// Release (including write barrier) semantics.
#[inline(always)]
pub unsafe fn pg_atomic_clear_flag(ptr: *mut pg_atomic_flag) {
    pg_atomic_clear_flag_impl(ptr);
}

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

/// pg_atomic_fetch_add_u32 - atomically add to variable
///
/// Returns the value of ptr before the arithmetic operation.
///
/// Full barrier semantics.
#[inline(always)]
pub unsafe fn pg_atomic_fetch_add_u32(ptr: *mut pg_atomic_uint32, add_: int32) -> uint32 {
    /* AssertPointerAlignment(ptr, 4) */
    Assert!(TYPEALIGN(4, ptr as usize) == ptr as usize);
    /* pg_atomic_fetch_add_u32_impl(ptr, add_) */
    AtomicU32::from_ptr(&raw mut (*ptr).value).fetch_add(add_ as uint32, Ordering::SeqCst)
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

/* 32-bit ARM has 64-bit atomics in Rust, but the C simulates them there. */
#[cfg(any(not(target_has_atomic = "64"), target_arch = "arm"))]
compile_error!(
    "the pg_atomic_*_u64 twins need 64-bit atomics (no twin of PG_HAVE_ATOMIC_U64_SIMULATION)"
);

/// pg_compiler_barrier - prevent the compiler from moving code across
///
/// `#define pg_compiler_barrier_impl() __asm__ __volatile__("" ::: "memory")`
///
/// An asm block without `nomem` may read and write any memory, which is
/// what the C's memory clobber says.
#[inline(always)]
pub fn pg_compiler_barrier() {
    unsafe { core::arch::asm!("", options(nostack, preserves_flags)) }
}

/// pg_memory_barrier - prevent the CPU from reordering memory access
///
/// A memory barrier must act as a compiler barrier, and in addition must
/// guarantee that all loads and stores issued prior to the barrier are
/// completed before any loads or stores issued after the barrier.  Unless
/// loads and stores are totally ordered (which is not the case on most
/// architectures) this requires issuing some sort of memory fencing
/// instruction.
///
/// `#define pg_memory_barrier() pg_memory_barrier_impl()`
///
/// x86-64 (arch-x86.h):
/// `#define pg_memory_barrier_impl() __asm__ __volatile__ ("lock; addl $0,0(%%rsp)" : : : "memory", "cc")`,
/// and on i386 the same with `%%esp`.  The asm block below has neither
/// `nomem` nor `preserves_flags`, which are the C's memory and cc clobbers.
///
/// elsewhere (generic-gcc.h, with HAVE_GCC__ATOMIC_INT32_CAS, which every
/// supported compiler has):
/// `#define pg_memory_barrier_impl() __atomic_thread_fence(__ATOMIC_SEQ_CST)`,
/// which `fence(Ordering::SeqCst)` is (both are LLVM's `fence seq_cst`).
#[inline(always)]
pub fn pg_memory_barrier() {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::asm!("lock; addl $0,0(%rsp)", options(att_syntax))
    }
    #[cfg(target_arch = "x86")]
    unsafe {
        core::arch::asm!("lock; addl $0,0(%esp)", options(att_syntax))
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    {
        fence(Ordering::SeqCst);
    }
}

/// pg_read_barrier - prevent the CPU from reordering memory access
///
/// x86 (arch-x86.h): `#define pg_read_barrier_impl() pg_compiler_barrier_impl()`
///
/// elsewhere (generic-gcc.h):
/// ```c
/// #define pg_read_barrier_impl() do \
/// { \
///     pg_compiler_barrier_impl(); \
///     __atomic_thread_fence(__ATOMIC_ACQUIRE); \
/// } while (0)
/// ```
#[inline(always)]
pub fn pg_read_barrier() {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        pg_compiler_barrier();
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    {
        pg_compiler_barrier();
        fence(Ordering::Acquire);
    }
}

/// pg_write_barrier - prevent the CPU from reordering memory access
///
/// x86 (arch-x86.h): `#define pg_write_barrier_impl() pg_compiler_barrier_impl()`
///
/// elsewhere (generic-gcc.h): the compiler barrier, then
/// `__atomic_thread_fence(__ATOMIC_RELEASE)`.
#[inline(always)]
pub fn pg_write_barrier() {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        pg_compiler_barrier();
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    {
        pg_compiler_barrier();
        fence(Ordering::Release);
    }
}

/// pg_atomic_read_u32 - unlocked read from atomic variable.
///
/// No barrier semantics.
#[inline(always)]
pub unsafe fn pg_atomic_read_u32(ptr: *mut pg_atomic_uint32) -> uint32 {
    /* AssertPointerAlignment(ptr, 4) */
    Assert!(TYPEALIGN(4, ptr as usize) == ptr as usize);
    /* pg_atomic_read_u32_impl(ptr): return ptr->value */
    core::ptr::read_volatile(&raw const (*ptr).value)
}

/// pg_atomic_read_membarrier_u32 - read with barrier semantics.
///
/// This read is guaranteed to return the current value, provided that the value
/// is only ever updated via operations with barrier semantics, such as
/// pg_atomic_compare_exchange_u32() and pg_atomic_write_membarrier_u32().
/// While this may be less performant than pg_atomic_read_u32(), it may be
/// easier to reason about correctness with this function in less performance-
/// sensitive code.
///
/// Full barrier semantics.
///
/// `pg_atomic_read_membarrier_u32_impl` is generic.h's
/// `pg_atomic_fetch_add_u32_impl(ptr, 0)` (no architecture header defines
/// it): `__sync_fetch_and_add` (generic-gcc.h) or `lock xaddl` (arch-x86.h),
/// `fetch_add(0)` with `SeqCst`.
#[inline(always)]
pub unsafe fn pg_atomic_read_membarrier_u32(ptr: *mut pg_atomic_uint32) -> uint32 {
    /* AssertPointerAlignment(ptr, 4) */
    Assert!(TYPEALIGN(4, ptr as usize) == ptr as usize);

    AtomicU32::from_ptr(&raw mut (*ptr).value).fetch_add(0, Ordering::SeqCst)
}

/// pg_atomic_write_u32 - write to atomic variable.
///
/// No barrier semantics.
#[inline(always)]
pub unsafe fn pg_atomic_write_u32(ptr: *mut pg_atomic_uint32, val: uint32) {
    /* AssertPointerAlignment(ptr, 4) */
    Assert!(TYPEALIGN(4, ptr as usize) == ptr as usize);

    /* pg_atomic_write_u32_impl(ptr, val): ptr->value = val */
    core::ptr::write_volatile(&raw mut (*ptr).value, val);
}

/// pg_atomic_init_u64
///
/// No barrier semantics.
#[inline(always)]
pub unsafe fn pg_atomic_init_u64(ptr: *mut pg_atomic_uint64, val: uint64) {
    /*
     * Can't necessarily enforce alignment - and don't need it - when using
     * the spinlock based fallback implementation. Therefore only assert when
     * not using it.
     */
    /* AssertPointerAlignment(ptr, 8) */
    Assert!(TYPEALIGN(8, ptr as usize) == ptr as usize);
    /* pg_atomic_init_u64_impl(ptr, val): ptr->value = val_ */
    core::ptr::write_volatile(&raw mut (*ptr).value, val);
}

/// pg_atomic_read_u64
///
/// No barrier semantics where 64-bit reads are single-copy atomic.
#[inline(always)]
pub unsafe fn pg_atomic_read_u64(ptr: *mut pg_atomic_uint64) -> uint64 {
    /* AssertPointerAlignment(ptr, 8) */
    Assert!(TYPEALIGN(8, ptr as usize) == ptr as usize);
    #[cfg(any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "powerpc",
        target_arch = "powerpc64"
    ))]
    {
        /*
         * On this platform aligned 64-bit reads are guaranteed to be atomic.
         */
        /* AssertPointerAlignment(ptr, 8) */
        Assert!(TYPEALIGN(8, ptr as usize) == ptr as usize);
        core::ptr::read_volatile(&raw const (*ptr).value)
    }
    #[cfg(not(any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "powerpc",
        target_arch = "powerpc64"
    )))]
    {
        let old: uint64 = 0;

        /*
         * 64-bit reads aren't atomic on all platforms. In the generic
         * implementation implement them as a compare/exchange with 0. That'll
         * fail or succeed, but always return the old value. Possibly might store
         * a 0, but only if the previous value also was a 0 - i.e. harmless.
         */
        match AtomicU64::from_ptr(&raw mut (*ptr).value).compare_exchange(
            old,
            0,
            Ordering::SeqCst,
            Ordering::SeqCst,
        ) {
            Ok(v) | Err(v) => v,
        }
    }
}

/// pg_atomic_write_u64
///
/// No barrier semantics where 64-bit writes are single-copy atomic.
#[inline(always)]
pub unsafe fn pg_atomic_write_u64(ptr: *mut pg_atomic_uint64, val: uint64) {
    /* AssertPointerAlignment(ptr, 8) */
    Assert!(TYPEALIGN(8, ptr as usize) == ptr as usize);
    #[cfg(any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "powerpc",
        target_arch = "powerpc64"
    ))]
    {
        /*
         * On this platform aligned 64bit writes are guaranteed to be atomic,
         * except if using the fallback implementation, where can't guarantee the
         * required alignment.
         */
        /* AssertPointerAlignment(ptr, 8) */
        Assert!(TYPEALIGN(8, ptr as usize) == ptr as usize);
        core::ptr::write_volatile(&raw mut (*ptr).value, val);
    }
    #[cfg(not(any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "powerpc",
        target_arch = "powerpc64"
    )))]
    {
        /*
         * 64 bit writes aren't safe on all platforms. In the generic
         * implementation implement them as an atomic exchange.
         */
        AtomicU64::from_ptr(&raw mut (*ptr).value).swap(val, Ordering::SeqCst);
    }
}

/// pg_atomic_fetch_sub_u32 - atomically subtract from variable
///
/// Returns the value of ptr before the arithmetic operation. Note that sub_
/// may not be INT_MIN due to platform limitations.
///
/// Full barrier semantics.
///
/// `pg_atomic_fetch_sub_u32_impl` is generic-gcc.h's
/// `__sync_fetch_and_sub(&ptr->value, sub_)` (on x86 too: arch-x86.h has no
/// fetch_sub), `fetch_sub` with `SeqCst`.
#[inline(always)]
pub unsafe fn pg_atomic_fetch_sub_u32(ptr: *mut pg_atomic_uint32, sub_: int32) -> uint32 {
    /* AssertPointerAlignment(ptr, 4) */
    Assert!(TYPEALIGN(4, ptr as usize) == ptr as usize);
    Assert!(sub_ != crate::libc::INT_MIN);
    AtomicU32::from_ptr(&raw mut (*ptr).value).fetch_sub(sub_ as uint32, Ordering::SeqCst)
}

/// pg_atomic_fetch_and_u32 - atomically bit-and and_ with variable
///
/// Returns the value of ptr before the arithmetic operation.
///
/// Full barrier semantics.
///
/// `pg_atomic_fetch_and_u32_impl` is generic-gcc.h's
/// `__sync_fetch_and_and(&ptr->value, and_)` (arch-x86.h has none),
/// `fetch_and` with `SeqCst`.
#[inline(always)]
pub unsafe fn pg_atomic_fetch_and_u32(ptr: *mut pg_atomic_uint32, and_: uint32) -> uint32 {
    /* AssertPointerAlignment(ptr, 4) */
    Assert!(TYPEALIGN(4, ptr as usize) == ptr as usize);
    AtomicU32::from_ptr(&raw mut (*ptr).value).fetch_and(and_, Ordering::SeqCst)
}

/// pg_atomic_fetch_or_u32 - atomically bit-or or_ with variable
///
/// Returns the value of ptr before the arithmetic operation.
///
/// Full barrier semantics.
///
/// `pg_atomic_fetch_or_u32_impl` is generic-gcc.h's
/// `__sync_fetch_and_or(&ptr->value, or_)` (arch-x86.h has none),
/// `fetch_or` with `SeqCst`.
#[inline(always)]
pub unsafe fn pg_atomic_fetch_or_u32(ptr: *mut pg_atomic_uint32, or_: uint32) -> uint32 {
    /* AssertPointerAlignment(ptr, 4) */
    Assert!(TYPEALIGN(4, ptr as usize) == ptr as usize);
    AtomicU32::from_ptr(&raw mut (*ptr).value).fetch_or(or_, Ordering::SeqCst)
}

/// pg_atomic_write_membarrier_u32 - write with barrier semantics.
///
/// The write is guaranteed to succeed as a whole, i.e., it's not possible to
/// observe a partial write for any reader.  Note that this correctly interacts
/// with both pg_atomic_compare_exchange_u32() and
/// pg_atomic_read_membarrier_u32().  While this may be less performant than
/// pg_atomic_write_u32(), it may be easier to reason about correctness with
/// this function in less performance-sensitive code.
///
/// Full barrier semantics.
///
/// `pg_atomic_write_membarrier_u32_impl` is generic.h's
/// `(void) pg_atomic_exchange_u32_impl(ptr, val)`; see
/// pg_atomic_exchange_u32 for the exchange.
#[inline(always)]
pub unsafe fn pg_atomic_write_membarrier_u32(ptr: *mut pg_atomic_uint32, val: uint32) {
    /* AssertPointerAlignment(ptr, 4) */
    Assert!(TYPEALIGN(4, ptr as usize) == ptr as usize);

    /* pg_atomic_write_membarrier_u32_impl(ptr, val) */
    let _ = AtomicU32::from_ptr(&raw mut (*ptr).value).swap(val, Ordering::SeqCst);
}

/// pg_atomic_exchange_u32 - exchange newval with current value
///
/// Returns the old value of 'ptr' before the swap.
///
/// Full barrier semantics.
///
/// `pg_atomic_exchange_u32_impl` is generic-gcc.h's
/// `__atomic_exchange_n(&ptr->value, newval, __ATOMIC_SEQ_CST)` wherever
/// HAVE_GCC__ATOMIC_INT32_CAS is defined (no architecture header defines
/// its own), a `swap` with `SeqCst`.
#[inline(always)]
pub unsafe fn pg_atomic_exchange_u32(ptr: *mut pg_atomic_uint32, newval: uint32) -> uint32 {
    /* AssertPointerAlignment(ptr, 4) */
    Assert!(TYPEALIGN(4, ptr as usize) == ptr as usize);

    /* pg_atomic_exchange_u32_impl(ptr, newval) */
    AtomicU32::from_ptr(&raw mut (*ptr).value).swap(newval, Ordering::SeqCst)
}

/// pg_atomic_compare_exchange_u32 - CAS operation
///
/// Atomically compare the current value of ptr with *expected and store newval
/// iff ptr and *expected have the same value. The current value of *ptr will
/// always be stored in *expected.
///
/// Return true if values have been exchanged, false otherwise.
///
/// Full barrier semantics.
///
/// `pg_atomic_compare_exchange_u32_impl` is generic-gcc.h's
/// `__atomic_compare_exchange_n(&ptr->value, expected, newval, false,
/// __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST)` where HAVE_GCC__ATOMIC_INT32_CAS is
/// defined, or arch-x86.h's `lock cmpxchgl`, a strong compare-exchange with
/// `SeqCst`.  On failure the value found is stored in `*expected`; on
/// success `*expected` already holds it (arch-x86.h stores it again, which
/// changes nothing).
#[inline(always)]
pub unsafe fn pg_atomic_compare_exchange_u32(
    ptr: *mut pg_atomic_uint32,
    expected: *mut uint32,
    newval: uint32,
) -> bool {
    /* AssertPointerAlignment(ptr, 4) */
    Assert!(TYPEALIGN(4, ptr as usize) == ptr as usize);
    /* AssertPointerAlignment(expected, 4) */
    Assert!(TYPEALIGN(4, expected as usize) == expected as usize);

    /* pg_atomic_compare_exchange_u32_impl(ptr, expected, newval) */
    match AtomicU32::from_ptr(&raw mut (*ptr).value).compare_exchange(
        *expected,
        newval,
        Ordering::SeqCst,
        Ordering::SeqCst,
    ) {
        Ok(_) => true,
        Err(current) => {
            *expected = current;
            false
        }
    }
}

/// pg_atomic_unlocked_write_u64
///
/// No barrier semantics.
///
/// `pg_atomic_unlocked_write_u64_impl` is generic.h's plain store
/// `ptr->value = val` (no architecture header defines its own), a volatile
/// write here.
#[inline(always)]
pub unsafe fn pg_atomic_unlocked_write_u64(ptr: *mut pg_atomic_uint64, val: uint64) {
    /* #ifndef PG_HAVE_ATOMIC_U64_SIMULATION: AssertPointerAlignment(ptr, 8) */
    Assert!(TYPEALIGN(8, ptr as usize) == ptr as usize);

    /* pg_atomic_unlocked_write_u64_impl(ptr, val): ptr->value = val */
    core::ptr::write_volatile(&raw mut (*ptr).value, val);
}

/// pg_atomic_exchange_u64
///
/// Full barrier semantics.
///
/// `pg_atomic_exchange_u64_impl` is generic-gcc.h's
/// `__atomic_exchange_n(&ptr->value, newval, __ATOMIC_SEQ_CST)` wherever
/// HAVE_GCC__ATOMIC_INT64_CAS is defined (no architecture header defines
/// its own), a `swap` with `SeqCst`.
#[inline(always)]
pub unsafe fn pg_atomic_exchange_u64(ptr: *mut pg_atomic_uint64, newval: uint64) -> uint64 {
    /* #ifndef PG_HAVE_ATOMIC_U64_SIMULATION: AssertPointerAlignment(ptr, 8) */
    Assert!(TYPEALIGN(8, ptr as usize) == ptr as usize);

    /* pg_atomic_exchange_u64_impl(ptr, newval) */
    AtomicU64::from_ptr(&raw mut (*ptr).value).swap(newval, Ordering::SeqCst)
}

/// pg_atomic_compare_exchange_u64
///
/// Full barrier semantics.
///
/// `pg_atomic_compare_exchange_u64_impl` is generic-gcc.h's
/// `__atomic_compare_exchange_n(&ptr->value, expected, newval, false,
/// __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST)`, or arch-x86.h's `lock cmpxchgq`, a
/// strong compare-exchange with `SeqCst`.  On failure the value found is
/// stored in `*expected`; on success `*expected` already holds it (arch-x86.h
/// stores it again, which changes nothing).  Both impls begin with
/// `AssertPointerAlignment(expected, 8)`.
#[inline(always)]
pub unsafe fn pg_atomic_compare_exchange_u64(
    ptr: *mut pg_atomic_uint64,
    expected: *mut uint64,
    newval: uint64,
) -> bool {
    /* #ifndef PG_HAVE_ATOMIC_U64_SIMULATION: AssertPointerAlignment(ptr, 8) */
    Assert!(TYPEALIGN(8, ptr as usize) == ptr as usize);
    /* AssertPointerAlignment(expected, 8) */
    Assert!(TYPEALIGN(8, expected as usize) == expected as usize);
    match AtomicU64::from_ptr(&raw mut (*ptr).value).compare_exchange(
        *expected,
        newval,
        Ordering::SeqCst,
        Ordering::SeqCst,
    ) {
        Ok(_) => true,
        Err(current) => {
            *expected = current;
            false
        }
    }
}

/// pg_atomic_fetch_add_u64
///
/// Full barrier semantics.
///
/// `pg_atomic_fetch_add_u64_impl` is generic-gcc.h's
/// `__sync_fetch_and_add(&ptr->value, add_)`, or arch-x86.h's `lock xaddq`,
/// `fetch_add` with `SeqCst`.
#[inline(always)]
pub unsafe fn pg_atomic_fetch_add_u64(ptr: *mut pg_atomic_uint64, add_: int64) -> uint64 {
    /* #ifndef PG_HAVE_ATOMIC_U64_SIMULATION: AssertPointerAlignment(ptr, 8) */
    Assert!(TYPEALIGN(8, ptr as usize) == ptr as usize);
    AtomicU64::from_ptr(&raw mut (*ptr).value).fetch_add(add_ as uint64, Ordering::SeqCst)
}

/// pg_atomic_fetch_sub_u64
///
/// Full barrier semantics.
///
/// `pg_atomic_fetch_sub_u64_impl` is generic-gcc.h's
/// `__sync_fetch_and_sub(&ptr->value, sub_)` (arch-x86.h has none),
/// `fetch_sub` with `SeqCst`; `sub_` is converted to uint64 as the builtin
/// converts it to the type of `ptr->value`.
#[inline(always)]
pub unsafe fn pg_atomic_fetch_sub_u64(ptr: *mut pg_atomic_uint64, sub_: int64) -> uint64 {
    /* #ifndef PG_HAVE_ATOMIC_U64_SIMULATION: AssertPointerAlignment(ptr, 8) */
    Assert!(TYPEALIGN(8, ptr as usize) == ptr as usize);
    Assert!(sub_ != PG_INT64_MIN);
    AtomicU64::from_ptr(&raw mut (*ptr).value).fetch_sub(sub_ as uint64, Ordering::SeqCst)
}

/// pg_atomic_fetch_and_u64
///
/// Full barrier semantics.
///
/// `pg_atomic_fetch_and_u64_impl` is generic-gcc.h's
/// `__sync_fetch_and_and(&ptr->value, and_)` (arch-x86.h has none),
/// `fetch_and` with `SeqCst`.
#[inline(always)]
pub unsafe fn pg_atomic_fetch_and_u64(ptr: *mut pg_atomic_uint64, and_: uint64) -> uint64 {
    /* #ifndef PG_HAVE_ATOMIC_U64_SIMULATION: AssertPointerAlignment(ptr, 8) */
    Assert!(TYPEALIGN(8, ptr as usize) == ptr as usize);
    AtomicU64::from_ptr(&raw mut (*ptr).value).fetch_and(and_, Ordering::SeqCst)
}

/// pg_atomic_fetch_or_u64
///
/// Full barrier semantics.
///
/// `pg_atomic_fetch_or_u64_impl` is generic-gcc.h's
/// `__sync_fetch_and_or(&ptr->value, or_)` (arch-x86.h has none),
/// `fetch_or` with `SeqCst`.
#[inline(always)]
pub unsafe fn pg_atomic_fetch_or_u64(ptr: *mut pg_atomic_uint64, or_: uint64) -> uint64 {
    /* #ifndef PG_HAVE_ATOMIC_U64_SIMULATION: AssertPointerAlignment(ptr, 8) */
    Assert!(TYPEALIGN(8, ptr as usize) == ptr as usize);
    AtomicU64::from_ptr(&raw mut (*ptr).value).fetch_or(or_, Ordering::SeqCst)
}

/// pg_atomic_add_fetch_u64
///
/// Full barrier semantics.
///
/// `pg_atomic_add_fetch_u64_impl` is generic.h's
/// `pg_atomic_fetch_add_u64_impl(ptr, add_) + add_`, the fetch form being
/// generic-gcc.h's `__sync_fetch_and_add(&ptr->value, add_)`; the addition
/// to the old value is done in uint64.
#[inline(always)]
pub unsafe fn pg_atomic_add_fetch_u64(ptr: *mut pg_atomic_uint64, add_: int64) -> uint64 {
    /* #ifndef PG_HAVE_ATOMIC_U64_SIMULATION: AssertPointerAlignment(ptr, 8) */
    Assert!(TYPEALIGN(8, ptr as usize) == ptr as usize);
    AtomicU64::from_ptr(&raw mut (*ptr).value)
        .fetch_add(add_ as uint64, Ordering::SeqCst)
        .wrapping_add(add_ as uint64)
}

/// pg_atomic_sub_fetch_u64
///
/// Returns the value of ptr after the arithmetic operation.
///
/// Full barrier semantics.
///
/// `pg_atomic_sub_fetch_u64_impl` is generic.h's
/// `pg_atomic_fetch_sub_u64_impl(ptr, sub_) - sub_`, the fetch form being
/// generic-gcc.h's `__sync_fetch_and_sub(&ptr->value, sub_)`; the
/// subtraction of the old value is done in uint64.
#[inline(always)]
pub unsafe fn pg_atomic_sub_fetch_u64(ptr: *mut pg_atomic_uint64, sub_: int64) -> uint64 {
    /* #ifndef PG_HAVE_ATOMIC_U64_SIMULATION: AssertPointerAlignment(ptr, 8) */
    Assert!(TYPEALIGN(8, ptr as usize) == ptr as usize);
    Assert!(sub_ != PG_INT64_MIN);
    AtomicU64::from_ptr(&raw mut (*ptr).value)
        .fetch_sub(sub_ as uint64, Ordering::SeqCst)
        .wrapping_sub(sub_ as uint64)
}

/// pg_atomic_read_membarrier_u64 - read with barrier semantics.
///
/// ```c
/// static inline uint64
/// pg_atomic_read_membarrier_u64(volatile pg_atomic_uint64 *ptr)
/// {
/// #ifndef PG_HAVE_ATOMIC_U64_SIMULATION
///     AssertPointerAlignment(ptr, 8);
/// #endif
///     return pg_atomic_read_membarrier_u64_impl(ptr);
/// }
/// ```
///
/// Full barrier semantics.
///
/// `pg_atomic_read_membarrier_u64_impl` is generic.h's
/// `pg_atomic_fetch_add_u64_impl(ptr, 0)` (no architecture header defines
/// it): `__sync_fetch_and_add` (generic-gcc.h) or `lock xaddq` (arch-x86.h),
/// `fetch_add(0)` with `SeqCst`.
#[inline(always)]
pub unsafe fn pg_atomic_read_membarrier_u64(ptr: *mut pg_atomic_uint64) -> uint64 {
    /* #ifndef PG_HAVE_ATOMIC_U64_SIMULATION: AssertPointerAlignment(ptr, 8) */
    Assert!(TYPEALIGN(8, ptr as usize) == ptr as usize);

    AtomicU64::from_ptr(&raw mut (*ptr).value).fetch_add(0, Ordering::SeqCst)
}

/// pg_atomic_write_membarrier_u64 - write with barrier semantics.
///
/// ```c
/// static inline void
/// pg_atomic_write_membarrier_u64(volatile pg_atomic_uint64 *ptr, uint64 val)
/// {
/// #ifndef PG_HAVE_ATOMIC_U64_SIMULATION
///     AssertPointerAlignment(ptr, 8);
/// #endif
///     pg_atomic_write_membarrier_u64_impl(ptr, val);
/// }
/// ```
///
/// Full barrier semantics.
///
/// `pg_atomic_write_membarrier_u64_impl` is generic.h's
/// `(void) pg_atomic_exchange_u64_impl(ptr, val)`; see
/// pg_atomic_exchange_u64 for the exchange.
#[inline(always)]
pub unsafe fn pg_atomic_write_membarrier_u64(ptr: *mut pg_atomic_uint64, val: uint64) {
    /* #ifndef PG_HAVE_ATOMIC_U64_SIMULATION: AssertPointerAlignment(ptr, 8) */
    Assert!(TYPEALIGN(8, ptr as usize) == ptr as usize);

    /* pg_atomic_write_membarrier_u64_impl(ptr, val) */
    let _ = AtomicU64::from_ptr(&raw mut (*ptr).value).swap(val, Ordering::SeqCst);
}

/* added by e57 */

/// Monotonically advance the given variable using only atomic operations
/// until it's at least the target value.  Returns the latest value observed,
/// which may or may not be the target value.
///
/// Full barrier semantics (even when value is unchanged).
///
/// ```c
/// static inline uint64
/// pg_atomic_monotonic_advance_u64(volatile pg_atomic_uint64 *ptr, uint64 target)
/// {
///     uint64      currval;
///
/// #ifndef PG_HAVE_ATOMIC_U64_SIMULATION
///     AssertPointerAlignment(ptr, 8);
/// #endif
///
///     currval = pg_atomic_read_u64_impl(ptr);
///     if (currval >= target)
///     {
///         pg_memory_barrier();
///         return currval;
///     }
///
///     while (currval < target)
///     {
///         if (pg_atomic_compare_exchange_u64(ptr, &currval, target))
///             return target;
///     }
///
///     return currval;
/// }
/// ```
///
/// `pg_atomic_read_u64_impl` is what pg_atomic_read_u64 calls after its
/// alignment Assert; the twin calls pg_atomic_read_u64, which repeats the
/// Assert made above and nothing else.
#[inline(always)]
pub unsafe fn pg_atomic_monotonic_advance_u64(
    ptr: *mut pg_atomic_uint64,
    target: uint64,
) -> uint64 {
    let mut currval: uint64;

    /* #ifndef PG_HAVE_ATOMIC_U64_SIMULATION: AssertPointerAlignment(ptr, 8) */
    Assert!(TYPEALIGN(8, ptr as usize) == ptr as usize);

    currval = pg_atomic_read_u64(ptr);
    if currval >= target {
        pg_memory_barrier();
        return currval;
    }

    while currval < target {
        if pg_atomic_compare_exchange_u64(ptr, &raw mut currval, target) {
            return target;
        }
    }

    currval
}
