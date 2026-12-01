//! Twins of the macros in src/include/utils/snapshot.h.

use core::ptr::null_mut;

use crate::*;

/// `#define InvalidSnapshot ((Snapshot) NULL)`
///
/// Bindgen does not translate a pointer cast; the twin has the C type,
/// Snapshot (SnapshotData *).
pub const InvalidSnapshot: Snapshot = null_mut();
