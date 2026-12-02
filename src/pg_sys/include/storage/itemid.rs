//! Twins of the macros in src/include/storage/itemid.h.
//!
//! The fields of ItemIdData are unsigned bit-fields narrower than int
//! (`unsigned lp_off:15, lp_flags:2, lp_len:15`), so a C read of one is
//! promoted to int (RULES.md section 4); the twins read them through
//! bindgen's raw-pointer accessors and return `c_int`.

use core::ffi::*;

use crate::*;

/// ItemIdGetLength
///
/// ```c
/// #define ItemIdGetLength(itemId) \
///    ((itemId)->lp_len)
/// ```
#[inline(always)]
pub unsafe fn ItemIdGetLength(itemId: *const ItemIdData) -> c_int {
    ItemIdData::lp_len_raw(itemId) as c_int
}

/// ItemIdGetOffset
///
/// ```c
/// #define ItemIdGetOffset(itemId) \
///    ((itemId)->lp_off)
/// ```
#[inline(always)]
pub unsafe fn ItemIdGetOffset(itemId: *const ItemIdData) -> c_int {
    ItemIdData::lp_off_raw(itemId) as c_int
}

/// ItemIdIsUsed
///      True iff item identifier is in use.
///
/// ```c
/// #define ItemIdIsUsed(itemId) \
///     ((itemId)->lp_flags != LP_UNUSED)
/// ```
#[inline(always)]
pub unsafe fn ItemIdIsUsed(itemId: *const ItemIdData) -> bool {
    ItemIdData::lp_flags_raw(itemId) as c_int != LP_UNUSED as c_int
}

/// ItemIdIsNormal
///      True iff item identifier is in state NORMAL.
///
/// ```c
/// #define ItemIdIsNormal(itemId) \
///     ((itemId)->lp_flags == LP_NORMAL)
/// ```
#[inline(always)]
pub unsafe fn ItemIdIsNormal(itemId: *const ItemIdData) -> bool {
    ItemIdData::lp_flags_raw(itemId) as c_int == LP_NORMAL as c_int
}

/// ItemIdIsRedirected
///      True iff item identifier is in state REDIRECT.
///
/// ```c
/// #define ItemIdIsRedirected(itemId) \
///     ((itemId)->lp_flags == LP_REDIRECT)
/// ```
#[inline(always)]
pub unsafe fn ItemIdIsRedirected(itemId: *const ItemIdData) -> bool {
    ItemIdData::lp_flags_raw(itemId) as c_int == LP_REDIRECT as c_int
}

/// ItemIdIsDead
///      True iff item identifier is in state DEAD.
///
/// ```c
/// #define ItemIdIsDead(itemId) \
///     ((itemId)->lp_flags == LP_DEAD)
/// ```
#[inline(always)]
pub unsafe fn ItemIdIsDead(itemId: *const ItemIdData) -> bool {
    ItemIdData::lp_flags_raw(itemId) as c_int == LP_DEAD as c_int
}

/// ItemIdHasStorage
///      True iff item identifier has associated storage.
///
/// ```c
/// #define ItemIdHasStorage(itemId) \
///     ((itemId)->lp_len != 0)
/// ```
#[inline(always)]
pub unsafe fn ItemIdHasStorage(itemId: *const ItemIdData) -> bool {
    ItemIdData::lp_len_raw(itemId) as c_int != 0
}
