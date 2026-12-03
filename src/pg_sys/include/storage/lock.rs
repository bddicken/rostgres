//! Twins of the macros in src/include/storage/lock.h.

use core::ffi::*;

use crate::*;

/// `#define LOCKBIT_ON(lockmode) (1 << (lockmode))`
///
/// The C expression is an int.  A `const fn`, since lock.c's conflict
/// table (a static initializer) is built from it.
#[inline(always)]
pub const fn LOCKBIT_ON(lockmode: c_int) -> c_int {
    1 << lockmode
}

/// `#define LOCKBIT_OFF(lockmode) (~(1 << (lockmode)))`
///
/// The C expression is an int.
#[inline(always)]
pub const fn LOCKBIT_OFF(lockmode: c_int) -> c_int {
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

/// The lockmgr's shared hash tables are partitioned to reduce contention.
/// To determine which partition a given locktag belongs to, compute the tag's
/// hash code with LockTagHashCode(), then apply one of these macros.
/// NB: NUM_LOCK_PARTITIONS must be a power of 2!
///
/// `#define LockHashPartition(hashcode) ((hashcode) % NUM_LOCK_PARTITIONS)`
///
/// For a uint32 hash code, the C expression is a uint32.
/// LockHashPartitionLockByProc() applies the macro to a ptrdiff_t, and has
/// its own twin computing in that type.
#[inline(always)]
pub fn LockHashPartition(hashcode: crate::uint32) -> crate::uint32 {
    hashcode % crate::NUM_LOCK_PARTITIONS as crate::uint32
}

/// ```c
/// #define LockHashPartitionLock(hashcode) \
///     (&MainLWLockArray[LOCK_MANAGER_LWLOCK_OFFSET + \
///         LockHashPartition(hashcode)].lock)
/// ```
///
/// The index is `int + uint32`, computed in uint32.
#[inline(always)]
pub unsafe fn LockHashPartitionLock(hashcode: crate::uint32) -> *mut crate::LWLock {
    unsafe {
        &raw mut (*crate::MainLWLockArray.offset(
            (crate::LOCK_MANAGER_LWLOCK_OFFSET as crate::uint32)
                .wrapping_add(LockHashPartition(hashcode)) as isize,
        ))
        .lock
    }
}

/// ```c
/// #define LockHashPartitionLockByIndex(i) \
///     (&MainLWLockArray[LOCK_MANAGER_LWLOCK_OFFSET + (i)].lock)
/// ```
///
/// Every caller passes an int partition number below NUM_LOCK_PARTITIONS.
#[inline(always)]
pub unsafe fn LockHashPartitionLockByIndex(i: c_int) -> *mut crate::LWLock {
    unsafe {
        &raw mut (*crate::MainLWLockArray
            .offset(crate::LOCK_MANAGER_LWLOCK_OFFSET.wrapping_add(i) as isize))
        .lock
    }
}

/// The deadlock detector needs to be able to access lockGroupLeader and
/// related fields in the PGPROC, so we arrange for those fields to be protected
/// by one of the lock hash partition locks.  Since the deadlock detector
/// acquires all such locks anyway, this makes it safe for it to access these
/// fields without doing anything extra.  To avoid contention as much as
/// possible, we map different PGPROCs to different partition locks.  The lock
/// used for a given lock group is determined by the group leader's pgprocno.
///
/// ```c
/// #define LockHashPartitionLockByProc(leader_pgproc) \
///     LockHashPartitionLock(GetNumberFromPGProc(leader_pgproc))
/// ```
///
/// The macros expand on a ptrdiff_t here: `(n) % NUM_LOCK_PARTITIONS` and
/// the index are computed in ptrdiff_t (isize).
#[inline(always)]
pub unsafe fn LockHashPartitionLockByProc(
    leader_pgproc: *const crate::PGPROC,
) -> *mut crate::LWLock {
    unsafe {
        let n: isize = crate::GetNumberFromPGProc(leader_pgproc);
        &raw mut (*crate::MainLWLockArray.offset(
            (crate::LOCK_MANAGER_LWLOCK_OFFSET as isize)
                .wrapping_add(n % crate::NUM_LOCK_PARTITIONS as isize),
        ))
        .lock
    }
}

/// ```c
/// #define GET_VXID_FROM_PGPROC(vxid_dst, proc) \
///     ((vxid_dst).procNumber = (proc).vxid.procNumber, \
///          (vxid_dst).localTransactionId = (proc).vxid.lxid)
/// ```
///
/// The macro assigns to its first argument and reads a PGPROC lvalue; the
/// twin takes both addresses.
#[inline(always)]
pub unsafe fn GET_VXID_FROM_PGPROC(
    vxid_dst: *mut crate::VirtualTransactionId,
    proc: *const crate::PGPROC,
) {
    (*vxid_dst).procNumber = (*proc).vxid.procNumber;
    (*vxid_dst).localTransactionId = (*proc).vxid.lxid;
}

/// `#define LOCK_LOCKTAG(lock) ((LockTagType) (lock).tag.locktag_type)`
///
/// The C macro takes the struct itself; the twin takes its address.  The
/// uint8 field is converted to the enum type, an unsigned int.
#[inline(always)]
pub unsafe fn LOCK_LOCKTAG(lock: *const crate::LOCK) -> crate::LockTagType {
    unsafe { (*lock).tag.locktag_type as crate::LockTagType }
}

/// ```c
/// #define VirtualTransactionIdIsRecoveredPreparedXact(vxid) \
///     ((vxid).procNumber == INVALID_PROC_NUMBER)
/// ```
///
/// The C macro takes the struct itself; the twin takes it by value.
/// `INVALID_PROC_NUMBER` is `(-1)`, an int, as ProcNumber is.
#[inline(always)]
pub fn VirtualTransactionIdIsRecoveredPreparedXact(vxid: VirtualTransactionId) -> bool {
    vxid.procNumber == INVALID_PROC_NUMBER as ProcNumber
}

/// `#define LOCK_LOCKMETHOD(lock) ((LOCKMETHODID) (lock).tag.locktag_lockmethodid)`
///
/// The C macro takes the LOCK itself; the twin takes its address.
#[inline(always)]
pub unsafe fn LOCK_LOCKMETHOD(lock: *const LOCK) -> LOCKMETHODID {
    unsafe { (*lock).tag.locktag_lockmethodid as LOCKMETHODID }
}

/// ```c
/// #define PROCLOCK_LOCKMETHOD(proclock) \
///     LOCK_LOCKMETHOD(*((proclock).tag.myLock))
/// ```
///
/// The C macro takes the PROCLOCK itself; the twin takes its address.
#[inline(always)]
pub unsafe fn PROCLOCK_LOCKMETHOD(proclock: *const PROCLOCK) -> LOCKMETHODID {
    unsafe { LOCK_LOCKMETHOD((*proclock).tag.myLock) }
}

/// `#define LOCALLOCK_LOCKMETHOD(llock) ((llock).tag.lock.locktag_lockmethodid)`
///
/// The C macro takes the LOCALLOCK itself; the twin takes its address.  There
/// is no cast: the expression is the uint8 field, which callers promote.
#[inline(always)]
pub unsafe fn LOCALLOCK_LOCKMETHOD(llock: *const LOCALLOCK) -> uint8 {
    unsafe { (*llock).tag.lock.locktag_lockmethodid }
}

/// `#define LOCALLOCK_LOCKTAG(llock) ((LockTagType) (llock).tag.lock.locktag_type)`
///
/// The C macro takes the LOCALLOCK itself; the twin takes its address.
#[inline(always)]
pub unsafe fn LOCALLOCK_LOCKTAG(llock: *const LOCALLOCK) -> LockTagType {
    unsafe { (*llock).tag.lock.locktag_type as LockTagType }
}
