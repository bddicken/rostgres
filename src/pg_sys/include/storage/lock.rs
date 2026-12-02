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

/// ```c
/// #define VirtualTransactionIdEquals(vxid1, vxid2) \
///     ((vxid1).procNumber == (vxid2).procNumber && \
///      (vxid1).localTransactionId == (vxid2).localTransactionId)
/// ```
///
/// The C macro takes the structs themselves; the twin takes them by value.
#[inline(always)]
pub fn VirtualTransactionIdEquals(
    vxid1: crate::VirtualTransactionId,
    vxid2: crate::VirtualTransactionId,
) -> bool {
    vxid1.procNumber == vxid2.procNumber && vxid1.localTransactionId == vxid2.localTransactionId
}

/// ```c
/// #define SetInvalidVirtualTransactionId(vxid) \
///     ((vxid).procNumber = INVALID_PROC_NUMBER, \
///      (vxid).localTransactionId = InvalidLocalTransactionId)
/// ```
///
/// The C macro assigns to the struct it is given; the twin takes its address.
/// `INVALID_PROC_NUMBER` is `(-1)`, an int, as ProcNumber is;
/// `InvalidLocalTransactionId` is `0`, converted to the unsigned type.
#[inline(always)]
pub unsafe fn SetInvalidVirtualTransactionId(vxid: *mut crate::VirtualTransactionId) {
    unsafe {
        (*vxid).procNumber = crate::INVALID_PROC_NUMBER as crate::ProcNumber;
        (*vxid).localTransactionId = crate::InvalidLocalTransactionId as crate::LocalTransactionId;
    }
}
