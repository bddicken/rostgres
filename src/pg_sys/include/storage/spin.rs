//! Twins of the inline functions in src/include/storage/spin.h.
//!
//! The C takes `volatile slock_t *`; the twins take `*mut slock_t`, and
//! the primitives they call (storage/s_lock.rs) access the lock through
//! atomic or volatile operations.

use crate::*;

/// ```c
/// static inline void
/// SpinLockInit(volatile slock_t *lock)
/// {
///     S_INIT_LOCK(lock);
/// }
/// ```
#[inline(always)]
pub unsafe fn SpinLockInit(lock: *mut slock_t) {
    S_INIT_LOCK(lock);
}

/// ```c
/// static inline void
/// SpinLockAcquire(volatile slock_t *lock)
/// {
///     S_LOCK(lock);
/// }
/// ```
///
/// S_LOCK() passes `__FILE__`, `__LINE__` and `__func__` of this function
/// to s_lock(), which puts them in the TEXT of the PANIC message if the
/// lock is stuck ("stuck spinlock detected at %s, %s:%d"), where the
/// exemption for the file and line fields of an error report does not
/// reach.  So the twin passes what the C passes: the header's path as the
/// Meson build spells it (build directory directly under the source root)
/// and the line of S_LOCK() in spin.h.
#[inline(always)]
pub unsafe fn SpinLockAcquire(lock: *mut slock_t) {
    S_LOCK(
        lock,
        c"../src/include/storage/spin.h".as_ptr(),
        58,
        c"SpinLockAcquire".as_ptr(),
    );
}

/// ```c
/// static inline void
/// SpinLockRelease(volatile slock_t *lock)
/// {
///     S_UNLOCK(lock);
/// }
/// ```
#[inline(always)]
pub unsafe fn SpinLockRelease(lock: *mut slock_t) {
    S_UNLOCK(lock);
}
