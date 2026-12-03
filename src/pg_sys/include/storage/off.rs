//! Twins of the macros in src/include/storage/off.h.

use core::ffi::*;

use crate::*;

/// `#define InvalidOffsetNumber ((OffsetNumber) 0)`
pub const InvalidOffsetNumber: OffsetNumber = 0;

/// `#define FirstOffsetNumber ((OffsetNumber) 1)`
pub const FirstOffsetNumber: OffsetNumber = 1;

/// `#define MaxOffsetNumber ((OffsetNumber) (BLCKSZ / sizeof(ItemIdData)))`
///
/// The quotient is a size_t, cast to OffsetNumber.
pub const MaxOffsetNumber: OffsetNumber =
    ((BLCKSZ as usize) / core::mem::size_of::<ItemIdData>()) as OffsetNumber;

/// OffsetNumberIsValid
///      True iff the offset number is valid.
///
/// ```c
/// #define OffsetNumberIsValid(offsetNumber) \
///     ((bool) ((offsetNumber != InvalidOffsetNumber) && \
///              (offsetNumber <= MaxOffsetNumber)))
/// ```
///
/// The macro takes any integer type; every caller passes an OffsetNumber.
/// Both sides of each comparison are promoted to int, which compares as
/// the uint16 values do.
#[inline(always)]
pub const fn OffsetNumberIsValid(offsetNumber: OffsetNumber) -> bool {
    (offsetNumber as c_int != InvalidOffsetNumber as c_int)
        && (offsetNumber as c_int <= MaxOffsetNumber as c_int)
}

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

/// OffsetNumberPrev
///
/// ```c
/// #define OffsetNumberPrev(offsetNumber) \
///     ((OffsetNumber) (-1 + (offsetNumber)))
/// ```
///
/// The sum is computed in int, the argument having been promoted, and then
/// truncated: the predecessor of 0 is 65535.
#[inline(always)]
pub const fn OffsetNumberPrev(offsetNumber: OffsetNumber) -> OffsetNumber {
    (-1 + offsetNumber as c_int) as OffsetNumber
}
