//! Twins of the macros in src/include/access/sdir.h.

use core::ffi::*;

use crate::*;

/// Determine the net effect of two direction specifications.
/// This relies on having ForwardScanDirection = +1, BackwardScanDirection = -1,
/// and will probably not do what you want if applied to any other values.
///
/// `#define ScanDirectionCombine(a, b)  ((a) * (b))`
///
/// Both operands are ScanDirection values (-1, 0 or +1), so the product
/// cannot overflow.  The C expression is an int.
#[inline(always)]
pub fn ScanDirectionCombine(a: ScanDirection, b: ScanDirection) -> c_int {
    (a as c_int) * (b as c_int)
}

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
