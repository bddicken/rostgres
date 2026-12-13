//! Twins of the spinlock primitives in src/include/storage/s_lock.h.
//!
//! The header chooses the implementation by the compiler's target CPU
//! (`__x86_64__`, `__aarch64__` and so on), as port/simd.h does, so the
//! twins choose with `cfg(target_arch)`, not with pg_config.h; only the ARM
//! branch also depends on a configure symbol, HAVE_GCC__SYNC_INT32_TAS.
//! slock_t itself comes from the bindings, which followed the same `#if`:
//! `int` on ARM, `unsigned char` on x86.
//!
//! Only the branches of the platforms Rostgres builds on are carried over
//! (x86-64, and 32- and 64-bit ARM with the int-width __sync builtin).  On
//! any other target this file fails to compile: the C there uses inline
//! assembly of its own (PowerPC, S/390, MIPS, ...), and a twin must be
//! written for it from the header.
//!
//! Only what the ported files use is here: TAS(), S_LOCK(), S_UNLOCK(),
//! S_INIT_LOCK(), init_spin_delay() and init_local_spin_delay().
//! TAS_SPIN() and SPIN_DELAY() are used only by s_lock.c.

use core::ffi::*;
#[cfg(any(target_arch = "arm", target_arch = "aarch64"))]
use core::sync::atomic::AtomicI32;
#[cfg(target_arch = "x86_64")]
use core::sync::atomic::AtomicU8;
use core::sync::atomic::Ordering;
#[cfg(target_arch = "x86_64")]
use core::sync::atomic::compiler_fence;

use crate::*;

#[cfg(not(any(
    target_arch = "x86_64",
    all(
        any(target_arch = "arm", target_arch = "aarch64"),
        HAVE_GCC__SYNC_INT32_TAS
    )
)))]
compile_error!("storage/s_lock.rs has no twin of this platform's spinlock; port it from s_lock.h");

/// x86-64:
///
/// ```c
/// static inline int
/// tas(volatile slock_t *lock)
/// {
///     slock_t     _res = 1;
///
///     __asm__ __volatile__(
///         "   lock            \n"
///         "   xchgb   %0,%1   \n"
/// :       "+q"(_res), "+m"(*lock)
/// :       /* no inputs */
/// :       "memory", "cc");
///     return (int) _res;
/// }
/// ```
///
/// An atomic swap is `xchg` on x86-64 (the `lock` prefix is implied).  The
/// asm's "memory" clobber keeps the compiler from moving any memory access
/// across it, which is what a sequentially consistent swap gives.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
pub unsafe fn tas(lock: *mut slock_t) -> c_int {
    let _res: slock_t = AtomicU8::from_ptr(lock).swap(1, Ordering::SeqCst);
    _res as c_int
}

/// ARM and ARM64:
///
/// ```c
/// static inline int
/// tas(volatile slock_t *lock)
/// {
///     return __sync_lock_test_and_set(lock, 1);
/// }
/// ```
///
/// __sync_lock_test_and_set() is an atomic exchange.  The GCC manual
/// ("Legacy __sync Built-in Functions") promises only an acquire barrier,
/// and GCC emits that; clang makes it sequentially consistent (`swpal` on
/// arm64, against `swpa` for acquire).  The twin takes the stronger of the
/// two: code such as WaitXLogInsertionsToFinish() and sinvaladt.c relies on
/// a spinlock acquire and release acting as a full memory barrier.
#[cfg(all(
    any(target_arch = "arm", target_arch = "aarch64"),
    HAVE_GCC__SYNC_INT32_TAS
))]
#[inline(always)]
pub unsafe fn tas(lock: *mut slock_t) -> c_int {
    AtomicI32::from_ptr(lock).swap(1, Ordering::SeqCst)
}

/// `#define TAS(lock) tas(lock)`
#[inline(always)]
pub unsafe fn TAS(lock: *mut slock_t) -> c_int {
    tas(lock)
}

/// x86-64, and ARM64:
///
/// ```c
/// #define TAS_SPIN(lock)    (*(lock) ? 1 : TAS(lock))
/// ```
///
/// On x86-64, "it's a win to use a non-locking test before the xchg proper,
/// but only when spinning"; on ARM64, "a win to use a non-locking test
/// before the TAS proper".  `*(lock)` reads through the C's `volatile
/// slock_t *`: a volatile load.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[inline(always)]
pub unsafe fn TAS_SPIN(lock: *mut slock_t) -> c_int {
    if core::ptr::read_volatile(lock) != 0 {
        1
    } else {
        TAS(lock)
    }
}

/// 32-bit ARM takes the default:
///
/// ```c
/// #if !defined(TAS_SPIN)
/// #define TAS_SPIN(lock)  TAS(lock)
/// #endif   /* TAS_SPIN */
/// ```
#[cfg(target_arch = "arm")]
#[inline(always)]
pub unsafe fn TAS_SPIN(lock: *mut slock_t) -> c_int {
    TAS(lock)
}

/// x86-64:
///
/// ```c
/// #define SPIN_DELAY() spin_delay()
///
/// static inline void
/// spin_delay(void)
/// {
///     /*
///      * Adding a PAUSE in the spin delay loop is demonstrably a no-op on
///      * Opteron, but it may be of some use on EM64T, so we keep it.
///      */
///     __asm__ __volatile__(
///         " rep; nop          \n");
/// }
/// ```
///
/// `rep; nop` is the encoding of PAUSE.  The asm has no "memory" clobber,
/// and `asm!` without `nomem` is at least as strong; `nostack` and
/// `preserves_flags` hold for PAUSE.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
pub unsafe fn spin_delay() {
    core::arch::asm!(" rep; nop", options(nostack, preserves_flags));
}

/// ARM64:
///
/// ```c
/// #define SPIN_DELAY() spin_delay()
///
/// static inline void
/// spin_delay(void)
/// {
///     /*
///      * Using an ISB instruction to delay in spinlock loops appears beneficial
///      * on high-core-count ARM64 processors.  It seems mostly a wash for smaller
///      * gear, and ISB doesn't exist at all on pre-v7 ARM chips.
///      */
///     __asm__ __volatile__(
///         " isb;              \n");
/// }
/// ```
#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub unsafe fn spin_delay() {
    core::arch::asm!(" isb;", options(nostack, preserves_flags));
}

/// x86-64 and ARM64: `#define SPIN_DELAY() spin_delay()`
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[inline(always)]
pub unsafe fn SPIN_DELAY() {
    spin_delay();
}

/// 32-bit ARM takes the default:
///
/// ```c
/// #if !defined(SPIN_DELAY)
/// #define SPIN_DELAY()    ((void) 0)
/// #endif   /* SPIN_DELAY */
/// ```
#[cfg(target_arch = "arm")]
#[inline(always)]
pub unsafe fn SPIN_DELAY() {}

/// ```c
/// #define S_LOCK(lock) \
///     (TAS(lock) ? s_lock((lock), __FILE__, __LINE__, __func__) : 0)
/// ```
///
/// The C macro is expanded inside SpinLockAcquire() (storage/spin.h), so
/// its `__func__` is "SpinLockAcquire" and its `__FILE__` and `__LINE__` are
/// spin.h's.  s_lock() prints them only in the "stuck spinlock detected"
/// PANIC; the caller passes them.
#[inline(always)]
pub unsafe fn S_LOCK(
    lock: *mut slock_t,
    file: *const c_char,
    line: c_int,
    func: *const c_char,
) -> c_int {
    if TAS(lock) != 0 {
        s_lock(lock, file, line, func)
    } else {
        0
    }
}

/// x86-64 takes the default for gcc:
///
/// ```c
/// #define S_UNLOCK(lock)  \
///     do { __asm__ __volatile__("" : : : "memory");  *(lock) = 0; } while (0)
/// ```
///
/// The empty asm is a compiler barrier and the store is a plain volatile
/// store.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
pub unsafe fn S_UNLOCK(lock: *mut slock_t) {
    compiler_fence(Ordering::SeqCst);
    core::ptr::write_volatile(lock, 0);
}

/// ARM and ARM64: `#define S_UNLOCK(lock) __sync_lock_release(lock)`
///
/// __sync_lock_release() stores 0 with release ordering.
#[cfg(all(
    any(target_arch = "arm", target_arch = "aarch64"),
    HAVE_GCC__SYNC_INT32_TAS
))]
#[inline(always)]
pub unsafe fn S_UNLOCK(lock: *mut slock_t) {
    AtomicI32::from_ptr(lock).store(0, Ordering::Release);
}

/// `#define S_INIT_LOCK(lock) S_UNLOCK(lock)`
#[inline(always)]
pub unsafe fn S_INIT_LOCK(lock: *mut slock_t) {
    S_UNLOCK(lock);
}

/// Support for spin delay which is useful in various places where
/// spinlock-like procedures take place.
///
/// ```c
/// static inline void
/// init_spin_delay(SpinDelayStatus *status,
///                 const char *file, int line, const char *func)
/// {
///     status->spins = 0;
///     status->delays = 0;
///     status->cur_delay = 0;
///     status->file = file;
///     status->line = line;
///     status->func = func;
/// }
/// ```
#[inline(always)]
pub unsafe fn init_spin_delay(
    status: *mut SpinDelayStatus,
    file: *const c_char,
    line: c_int,
    func: *const c_char,
) {
    (*status).spins = 0;
    (*status).delays = 0;
    (*status).cur_delay = 0;
    (*status).file = file;
    (*status).line = line;
    (*status).func = func;
}

/// ```c
/// #define init_local_spin_delay(status) init_spin_delay(status, __FILE__, __LINE__, __func__)
/// ```
///
/// `__FILE__` and `__LINE__` are the caller's, as `ereport!` takes them
/// (the Rust file's name and line), and `__func__` is the caller's
/// `pg_func!` name.  perform_spin_delay() prints them only in the "stuck
/// spinlock detected" PANIC.
#[macro_export]
macro_rules! init_local_spin_delay {
    ($status:expr) => {
        $crate::init_spin_delay(
            $status,
            $crate::__pg_file!(),
            ::core::line!() as ::core::ffi::c_int,
            __PG_FUNC__,
        )
    };
}
