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
