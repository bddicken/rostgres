//! Twins of the macros in src/include/storage/lock.h.

use core::ffi::*;

/// `#define LOCKBIT_ON(lockmode) (1 << (lockmode))`
///
/// The C expression is an int.
#[inline(always)]
pub fn LOCKBIT_ON(lockmode: c_int) -> c_int {
    1 << lockmode
}

/// `#define LOCKBIT_OFF(lockmode) (~(1 << (lockmode)))`
///
/// The C expression is an int.
#[inline(always)]
pub fn LOCKBIT_OFF(lockmode: c_int) -> c_int {
    !(1 << lockmode)
}
