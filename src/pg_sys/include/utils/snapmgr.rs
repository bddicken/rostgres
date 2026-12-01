//! Twins of the macros in src/include/utils/snapmgr.h.

use crate::*;

/// `#define SnapshotSelf (&SnapshotSelfData)`
///
/// A function, since the address of an extern static is not a constant
/// expression in Rust.  Its type is that of the C expression, a Snapshot
/// (SnapshotData *).
#[inline(always)]
pub unsafe fn SnapshotSelf() -> Snapshot {
    &raw mut SnapshotSelfData
}
