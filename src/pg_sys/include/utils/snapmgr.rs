//! Twins of the macros in src/include/utils/snapmgr.h.

use crate::*;

/// `#define SnapshotAny (&SnapshotAnyData)`
///
/// A function, as SnapshotSelf below is.
#[inline(always)]
pub unsafe fn SnapshotAny() -> Snapshot {
    &raw mut SnapshotAnyData
}

/// `#define SnapshotSelf (&SnapshotSelfData)`
///
/// A function, since the address of an extern static is not a constant
/// expression in Rust.  Its type is that of the C expression, a Snapshot
/// (SnapshotData *).
#[inline(always)]
pub unsafe fn SnapshotSelf() -> Snapshot {
    &raw mut SnapshotSelfData
}

/// We don't provide a static SnapshotDirty variable because it would be
/// non-reentrant.  Instead, users of that snapshot type should declare a
/// local variable of type SnapshotData, and initialize it with this macro.
///
/// ```c
/// #define InitDirtySnapshot(snapshotdata)  \
///     ((snapshotdata).snapshot_type = SNAPSHOT_DIRTY)
/// ```
///
/// The C macro takes the struct itself, an lvalue; the twin takes its
/// address: `InitDirtySnapshot(snap)` is written
/// `InitDirtySnapshot(&raw mut snap)`.  Only the one field is written, as in
/// the C.
#[inline(always)]
pub unsafe fn InitDirtySnapshot(snapshotdata: *mut SnapshotData) {
    (*snapshotdata).snapshot_type = SNAPSHOT_DIRTY;
}

/// ```c
/// #define InitNonVacuumableSnapshot(snapshotdata, vistestp)  \
///     ((snapshotdata).snapshot_type = SNAPSHOT_NON_VACUUMABLE, \
///      (snapshotdata).vistest = (vistestp))
/// ```
///
/// The C macro takes the struct itself, an lvalue; the twin takes its
/// address: `InitNonVacuumableSnapshot(snap, vistest)` is written
/// `InitNonVacuumableSnapshot(&raw mut snap, vistest)`.  Only the two fields
/// are written, as in the C.
#[inline(always)]
pub unsafe fn InitNonVacuumableSnapshot(
    snapshotdata: *mut SnapshotData,
    vistestp: *mut GlobalVisState,
) {
    (*snapshotdata).snapshot_type = SNAPSHOT_NON_VACUUMABLE;
    (*snapshotdata).vistest = vistestp;
}

/// Is the snapshot implemented as an MVCC snapshot (i.e. it uses
/// SNAPSHOT_MVCC)? If so, there will be at most one visible tuple in a chain
/// of updated tuples, and each visible tuple will be seen exactly once.
///
/// ```c
/// #define IsMVCCSnapshot(snapshot)  \
///     ((snapshot)->snapshot_type == SNAPSHOT_MVCC)
/// ```
#[inline(always)]
pub unsafe fn IsMVCCSnapshot(snapshot: Snapshot) -> bool {
    (*snapshot).snapshot_type == SNAPSHOT_MVCC
}

/// Special kind of MVCC snapshot, used during logical decoding. The visibility
/// is checked from the perspective of an already committed transaction that is
/// being decoded.
///
/// ```c
/// #define IsHistoricMVCCSnapshot(snapshot)  \
///     ((snapshot)->snapshot_type == SNAPSHOT_HISTORIC_MVCC)
/// ```
#[inline(always)]
pub unsafe fn IsHistoricMVCCSnapshot(snapshot: Snapshot) -> bool {
    (*snapshot).snapshot_type == SNAPSHOT_HISTORIC_MVCC
}

/// Is the snapshot either an MVCC snapshot or has equivalent visibility
/// semantics (see IsMVCCSnapshot())?
///
/// ```c
/// #define IsMVCCLikeSnapshot(snapshot)  \
///     (IsMVCCSnapshot(snapshot) || IsHistoricMVCCSnapshot(snapshot))
/// ```
#[inline(always)]
pub unsafe fn IsMVCCLikeSnapshot(snapshot: Snapshot) -> bool {
    IsMVCCSnapshot(snapshot) || IsHistoricMVCCSnapshot(snapshot)
}
