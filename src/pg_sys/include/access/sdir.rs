//! Twins of the macros in src/include/access/sdir.h.

use crate::*;

/// ScanDirectionIsBackward
///     True iff scan direction is backward.
///
/// ```c
/// #define ScanDirectionIsBackward(direction) \
///     ((bool) ((direction) == BackwardScanDirection))
/// ```
#[inline(always)]
pub fn ScanDirectionIsBackward(direction: ScanDirection) -> bool {
    direction == BackwardScanDirection
}

/// ScanDirectionIsForward
///     True iff scan direction is forward.
///
/// ```c
/// #define ScanDirectionIsForward(direction) \
///     ((bool) ((direction) == ForwardScanDirection))
/// ```
#[inline(always)]
pub fn ScanDirectionIsForward(direction: ScanDirection) -> bool {
    direction == ForwardScanDirection
}
