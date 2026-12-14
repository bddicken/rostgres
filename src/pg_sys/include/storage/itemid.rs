//! Twins of the macros in src/include/storage/itemid.h.
//!
//! The fields of ItemIdData are unsigned bit-fields narrower than int
//! (`unsigned lp_off:15, lp_flags:2, lp_len:15`), so a C read of one is
//! promoted to int (RULES.md section 4); the twins read them through
//! bindgen's raw-pointer accessors and return `c_int`.

use core::ffi::*;

use crate::*;

/*
 * PERF: the three bit-fields of ItemIdData share one 32-bit unit.  On a
 * little-endian machine the C compiler allocates them from the unit's low
 * bit: lp_off is bits 0 to 14, lp_flags bits 15 and 16, lp_len bits 17 to
 * 31 (bindgen's accessors say the same: offsets 0, 15 and 17).  Those
 * accessors assemble a field from its bytes one at a time, which LLVM does
 * not always merge into one load, while the C reads the unit once.  On a
 * little-endian machine the functions below read or write the whole unit
 * (an ItemIdData is 4-aligned), which gives the same values; a write
 * changes only the bits of its own field, as the C's assignment to a
 * bit-field does.  Big-endian machines keep bindgen's accessors.
 */
#[cfg(target_endian = "little")]
const LP_OFF_MASK: u32 = 0x7fff;
#[cfg(target_endian = "little")]
const LP_FLAGS_SHIFT: u32 = 15;
#[cfg(target_endian = "little")]
const LP_LEN_SHIFT: u32 = 17;

/// PERF: the raw lp_off of an item identifier (see above).
#[inline(always)]
pub unsafe fn ItemIdRawOffset(itemId: *const ItemIdData) -> c_uint {
    #[cfg(target_endian = "little")]
    {
        (itemId as *const u32).read() & LP_OFF_MASK
    }
    #[cfg(not(target_endian = "little"))]
    {
        ItemIdData::lp_off_raw(itemId)
    }
}

/// PERF: the raw lp_flags of an item identifier (see above).
#[inline(always)]
pub unsafe fn ItemIdRawFlags(itemId: *const ItemIdData) -> c_uint {
    #[cfg(target_endian = "little")]
    {
        ((itemId as *const u32).read() >> LP_FLAGS_SHIFT) & 3
    }
    #[cfg(not(target_endian = "little"))]
    {
        ItemIdData::lp_flags_raw(itemId)
    }
}

/// PERF: the raw lp_len of an item identifier (see above).
#[inline(always)]
pub unsafe fn ItemIdRawLength(itemId: *const ItemIdData) -> c_uint {
    #[cfg(target_endian = "little")]
    {
        (itemId as *const u32).read() >> LP_LEN_SHIFT
    }
    #[cfg(not(target_endian = "little"))]
    {
        ItemIdData::lp_len_raw(itemId)
    }
}

/// PERF: `itemId->lp_off = val` (see above): the low 15 bits of val.
#[inline(always)]
pub unsafe fn ItemIdSetRawOffset(itemId: *mut ItemIdData, val: c_uint) {
    #[cfg(target_endian = "little")]
    {
        let w = (itemId as *const u32).read();
        (itemId as *mut u32).write((w & !LP_OFF_MASK) | (val & LP_OFF_MASK));
    }
    #[cfg(not(target_endian = "little"))]
    {
        ItemIdData::set_lp_off_raw(itemId, val);
    }
}

/// PERF: `itemId->lp_flags = val` (see above): the low 2 bits of val.
#[inline(always)]
pub unsafe fn ItemIdSetRawFlags(itemId: *mut ItemIdData, val: c_uint) {
    #[cfg(target_endian = "little")]
    {
        let w = (itemId as *const u32).read();
        (itemId as *mut u32).write((w & !(3 << LP_FLAGS_SHIFT)) | ((val & 3) << LP_FLAGS_SHIFT));
    }
    #[cfg(not(target_endian = "little"))]
    {
        ItemIdData::set_lp_flags_raw(itemId, val);
    }
}

/// PERF: `itemId->lp_len = val` (see above): the low 15 bits of val.
#[inline(always)]
pub unsafe fn ItemIdSetRawLength(itemId: *mut ItemIdData, val: c_uint) {
    #[cfg(target_endian = "little")]
    {
        let w = (itemId as *const u32).read();
        (itemId as *mut u32)
            .write((w & !(LP_OFF_MASK << LP_LEN_SHIFT)) | ((val & LP_OFF_MASK) << LP_LEN_SHIFT));
    }
    #[cfg(not(target_endian = "little"))]
    {
        ItemIdData::set_lp_len_raw(itemId, val);
    }
}

/// PERF: the three assignments of ItemIdSetUnused() and the others below,
/// lp_flags, then lp_off, then lp_len, as one write of the unit: each of
/// them replaces its own bits only, so together they replace all 32.
#[inline(always)]
unsafe fn ItemIdSetAll(itemId: *mut ItemIdData, flags: c_uint, off: c_uint, len: c_uint) {
    #[cfg(target_endian = "little")]
    {
        (itemId as *mut u32).write(
            (off & LP_OFF_MASK)
                | ((flags & 3) << LP_FLAGS_SHIFT)
                | ((len & LP_OFF_MASK) << LP_LEN_SHIFT),
        );
    }
    #[cfg(not(target_endian = "little"))]
    {
        ItemIdData::set_lp_flags_raw(itemId, flags);
        ItemIdData::set_lp_off_raw(itemId, off);
        ItemIdData::set_lp_len_raw(itemId, len);
    }
}

/// ItemIdGetLength
///
/// ```c
/// #define ItemIdGetLength(itemId) \
///    ((itemId)->lp_len)
/// ```
#[inline(always)]
pub unsafe fn ItemIdGetLength(itemId: *const ItemIdData) -> c_int {
    ItemIdRawLength(itemId) as c_int
}

/// ItemIdGetOffset
///
/// ```c
/// #define ItemIdGetOffset(itemId) \
///    ((itemId)->lp_off)
/// ```
#[inline(always)]
pub unsafe fn ItemIdGetOffset(itemId: *const ItemIdData) -> c_int {
    ItemIdRawOffset(itemId) as c_int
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
    ItemIdRawOffset(itemId) as c_int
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
    ItemIdRawFlags(itemId) as c_int != LP_UNUSED as c_int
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
    ItemIdRawFlags(itemId) as c_int == LP_NORMAL as c_int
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
    ItemIdRawFlags(itemId) as c_int == LP_REDIRECT as c_int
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
    ItemIdRawFlags(itemId) as c_int == LP_DEAD as c_int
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
    ItemIdRawLength(itemId) as c_int != 0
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
    ItemIdSetAll(itemId, LP_UNUSED as c_uint, 0, 0);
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
    ItemIdSetAll(itemId, LP_NORMAL as c_uint, off, len);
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
    ItemIdSetAll(itemId, LP_REDIRECT as c_uint, link, 0);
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
    ItemIdSetAll(itemId, LP_DEAD as c_uint, 0, 0);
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
    ItemIdSetRawFlags(itemId, LP_DEAD as c_uint);
}
