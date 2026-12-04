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

/// ItemIdGetRedirect
/// In a REDIRECT pointer, lp_off holds offset number for next line pointer
///
/// ```c
/// #define ItemIdGetRedirect(itemId) \
///    ((itemId)->lp_off)
/// ```
#[inline(always)]
pub unsafe fn ItemIdGetRedirect(itemId: *const ItemIdData) -> c_int {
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

/*
 * The setters below assign to the bit-fields through bindgen's raw
 * accessors, which keep the low bits of the value as the C assignment to an
 * `unsigned` bit-field does (the value is converted modulo 2^15, or 2^2 for
 * lp_flags).  The C macros take an expression of any integer type; the
 * twins take `c_uint`, and a caller converts its value with `as c_uint`,
 * which keeps the low 32 bits and so the same low 15.  The three fields share
 * one 32-bit unit; each setter changes only its own bits, so the order of the
 * assignments does not show in the result, and the twins keep the C's order
 * anyway.
 */

/// ItemIdSetUnused
///      Set the item identifier to be UNUSED, with no storage.
///      Beware of multiple evaluations of itemId!
///
/// ```c
/// #define ItemIdSetUnused(itemId) \
/// ( \
///     (itemId)->lp_flags = LP_UNUSED, \
///     (itemId)->lp_off = 0, \
///     (itemId)->lp_len = 0 \
/// )
/// ```
#[inline(always)]
pub unsafe fn ItemIdSetUnused(itemId: *mut ItemIdData) {
    ItemIdData::set_lp_flags_raw(itemId, LP_UNUSED as c_uint);
    ItemIdData::set_lp_off_raw(itemId, 0);
    ItemIdData::set_lp_len_raw(itemId, 0);
}

/// ItemIdSetNormal
///      Set the item identifier to be NORMAL, with the specified storage.
///      Beware of multiple evaluations of itemId!
///
/// ```c
/// #define ItemIdSetNormal(itemId, off, len) \
/// ( \
///     (itemId)->lp_flags = LP_NORMAL, \
///     (itemId)->lp_off = (off), \
///     (itemId)->lp_len = (len) \
/// )
/// ```
#[inline(always)]
pub unsafe fn ItemIdSetNormal(itemId: *mut ItemIdData, off: c_uint, len: c_uint) {
    ItemIdData::set_lp_flags_raw(itemId, LP_NORMAL as c_uint);
    ItemIdData::set_lp_off_raw(itemId, off);
    ItemIdData::set_lp_len_raw(itemId, len);
}

/// ItemIdSetRedirect
///      Set the item identifier to be REDIRECT, with the specified link.
///      Beware of multiple evaluations of itemId!
///
/// ```c
/// #define ItemIdSetRedirect(itemId, link) \
/// ( \
///     (itemId)->lp_flags = LP_REDIRECT, \
///     (itemId)->lp_off = (link), \
///     (itemId)->lp_len = 0 \
/// )
/// ```
#[inline(always)]
pub unsafe fn ItemIdSetRedirect(itemId: *mut ItemIdData, link: c_uint) {
    ItemIdData::set_lp_flags_raw(itemId, LP_REDIRECT as c_uint);
    ItemIdData::set_lp_off_raw(itemId, link);
    ItemIdData::set_lp_len_raw(itemId, 0);
}

/// ItemIdSetDead
///      Set the item identifier to be DEAD, with no storage.
///      Beware of multiple evaluations of itemId!
///
/// ```c
/// #define ItemIdSetDead(itemId) \
/// ( \
///     (itemId)->lp_flags = LP_DEAD, \
///     (itemId)->lp_off = 0, \
///     (itemId)->lp_len = 0 \
/// )
/// ```
#[inline(always)]
pub unsafe fn ItemIdSetDead(itemId: *mut ItemIdData) {
    ItemIdData::set_lp_flags_raw(itemId, LP_DEAD as c_uint);
    ItemIdData::set_lp_off_raw(itemId, 0);
    ItemIdData::set_lp_len_raw(itemId, 0);
}

/// ItemIdMarkDead
///      Set the item identifier to be DEAD, keeping its existing storage.
///
/// Note: in indexes, this is used as if it were a hint-bit mechanism;
/// we trust that multiple processors can do this in parallel and get
/// the same result.
///
/// ```c
/// #define ItemIdMarkDead(itemId) \
/// ( \
///     (itemId)->lp_flags = LP_DEAD \
/// )
/// ```
#[inline(always)]
pub unsafe fn ItemIdMarkDead(itemId: *mut ItemIdData) {
    ItemIdData::set_lp_flags_raw(itemId, LP_DEAD as c_uint);
}
