//! Twins of the macros in src/include/access/sdir.h.

use core::ffi::*;

use crate::*;

/// Determine the net effect of two direction specifications.
/// This relies on having ForwardScanDirection = +1, BackwardScanDirection = -1,
/// and will probably not do what you want if applied to any other values.
///
/// `#define ScanDirectionCombine(a, b)  ((a) * (b))`
///
/// The operands are int enum values and the product is an int; it wraps as
/// C's does under -fwrapv (for the three values of the enum it cannot
/// overflow).
#[inline(always)]
pub fn ScanDirectionCombine(a: ScanDirection, b: ScanDirection) -> c_int {
    a.wrapping_mul(b)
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

/// ScanDirectionIsNoMovement
///     True iff scan direction indicates no movement.
///
/// ```c
/// #define ScanDirectionIsNoMovement(direction) \
///     ((bool) ((direction) == NoMovementScanDirection))
/// ```
#[inline(always)]
pub fn ScanDirectionIsNoMovement(direction: ScanDirection) -> bool {
    direction == NoMovementScanDirection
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
