//! Twins of the macros in src/include/access/xlogutils.h.

use crate::*;

/// ```c
/// #define InHotStandby (standbyState >= STANDBY_SNAPSHOT_PENDING)
/// ```
///
/// A function, since the macro reads a variable each time it is used.
#[inline(always)]
pub unsafe fn InHotStandby() -> bool {
    standbyState >= STANDBY_SNAPSHOT_PENDING
}
