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

/// `#define LocalTransactionIdIsValid(lxid) ((lxid) != InvalidLocalTransactionId)`
///
/// `#define InvalidLocalTransactionId 0`, an int, converted to the unsigned
/// LocalTransactionId for the comparison.
#[inline(always)]
pub fn LocalTransactionIdIsValid(lxid: crate::LocalTransactionId) -> bool {
    lxid != crate::InvalidLocalTransactionId as crate::LocalTransactionId
}

/// ```c
/// #define VirtualTransactionIdIsValid(vxid) \
///     (LocalTransactionIdIsValid((vxid).localTransactionId))
/// ```
///
/// The C macro takes the struct itself; the twin takes it by value.
#[inline(always)]
pub fn VirtualTransactionIdIsValid(vxid: crate::VirtualTransactionId) -> bool {
    LocalTransactionIdIsValid(vxid.localTransactionId)
}
