//! Twins of the macros in src/include/storage/off.h.

use core::ffi::*;

use crate::*;

/// `#define InvalidOffsetNumber ((OffsetNumber) 0)`
pub const InvalidOffsetNumber: OffsetNumber = 0;

/// `#define FirstOffsetNumber ((OffsetNumber) 1)`
pub const FirstOffsetNumber: OffsetNumber = 1;

/// OffsetNumberNext
///      Increments the argument.  These macros look pointless
///      but they help us disambiguate the different manipulations on
///      OffsetNumbers (e.g., sometimes we subtract one from an
///      OffsetNumber to move back, and sometimes we do so to form a
///      real C array index).
///
/// ```c
/// #define OffsetNumberNext(offsetNumber) \
///     ((OffsetNumber) (1 + (offsetNumber)))
/// ```
///
/// The sum is computed in int, the argument having been promoted, and then
/// truncated: the successor of 65535 is 0.
#[inline(always)]
pub const fn OffsetNumberNext(offsetNumber: OffsetNumber) -> OffsetNumber {
    (1 + offsetNumber as c_int) as OffsetNumber
}
