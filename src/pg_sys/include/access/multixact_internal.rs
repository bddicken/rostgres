//! Twins of the macros and inline functions in
//! src/include/access/multixact_internal.h.
//!
//! `MULTIXACT_FLAGBYTES_PER_GROUP` and `MULTIXACT_MEMBERS_PER_MEMBERGROUP`
//! are plain `int` in C, which is what bindgen emits for them.

use core::mem::size_of;

use crate::*;

/// size in bytes of a complete group
///
/// ```c
/// #define MULTIXACT_MEMBERGROUP_SIZE \
///     (sizeof(TransactionId) * MULTIXACT_MEMBERS_PER_MEMBERGROUP + MULTIXACT_FLAGBYTES_PER_GROUP)
/// ```
///
/// The sizeof makes the whole expression a size_t.
pub const MULTIXACT_MEMBERGROUP_SIZE: usize = size_of::<TransactionId>()
    * MULTIXACT_MEMBERS_PER_MEMBERGROUP as usize
    + MULTIXACT_FLAGBYTES_PER_GROUP as usize;

/// Storage space consumed by a range of offsets, in bytes
#[inline(always)]
pub unsafe fn MultiXactOffsetStorageSize(
    new_offset: MultiXactOffset,
    old_offset: MultiXactOffset,
) -> uint64 {
    let size_per_member: uint64;

    Assert!(new_offset >= old_offset);
    /* size_t / int is computed as size_t */
    size_per_member =
        (MULTIXACT_MEMBERGROUP_SIZE / MULTIXACT_MEMBERS_PER_MEMBERGROUP as usize) as uint64;
    new_offset
        .wrapping_sub(old_offset)
        .wrapping_mul(size_per_member)
}

/* added by e47 */

/// We need 8 bytes per offset
///
/// `#define MULTIXACT_OFFSETS_PER_PAGE (BLCKSZ / sizeof(MultiXactOffset))`
///
/// The int BLCKSZ is converted to size_t; the quotient is a size_t (1024 at
/// the default BLCKSZ).
pub const MULTIXACT_OFFSETS_PER_PAGE: usize = BLCKSZ as usize / size_of::<MultiXactOffset>();

/// ```c
/// static inline int64
/// MultiXactIdToOffsetPage(MultiXactId multi)
/// {
///     return multi / MULTIXACT_OFFSETS_PER_PAGE;
/// }
/// ```
///
/// The MultiXactId is converted to size_t for the division; the quotient is
/// converted to the int64 result.
#[inline(always)]
pub fn MultiXactIdToOffsetPage(multi: MultiXactId) -> int64 {
    (multi as usize / MULTIXACT_OFFSETS_PER_PAGE) as int64
}

/// ```c
/// static inline int
/// MultiXactIdToOffsetEntry(MultiXactId multi)
/// {
///     return multi % MULTIXACT_OFFSETS_PER_PAGE;
/// }
/// ```
///
/// The remainder is a size_t below MULTIXACT_OFFSETS_PER_PAGE, converted to
/// the int result.
#[inline(always)]
pub fn MultiXactIdToOffsetEntry(multi: MultiXactId) -> core::ffi::c_int {
    (multi as usize % MULTIXACT_OFFSETS_PER_PAGE) as core::ffi::c_int
}

/// ```c
/// static inline int64
/// MultiXactIdToOffsetSegment(MultiXactId multi)
/// {
///     return MultiXactIdToOffsetPage(multi) / SLRU_PAGES_PER_SEGMENT;
/// }
/// ```
///
/// int64 / int, computed in int64.
#[inline(always)]
pub fn MultiXactIdToOffsetSegment(multi: MultiXactId) -> int64 {
    MultiXactIdToOffsetPage(multi) / SLRU_PAGES_PER_SEGMENT as int64
}

/// ```c
/// #define MULTIXACT_MEMBERGROUPS_PER_PAGE (BLCKSZ / MULTIXACT_MEMBERGROUP_SIZE)
/// ```
///
/// The int BLCKSZ is converted to size_t; the quotient is a size_t (409 at
/// the default BLCKSZ).
pub const MULTIXACT_MEMBERGROUPS_PER_PAGE: usize = BLCKSZ as usize / MULTIXACT_MEMBERGROUP_SIZE;

/// ```c
/// #define MULTIXACT_MEMBERS_PER_PAGE \
///     (MULTIXACT_MEMBERGROUPS_PER_PAGE * MULTIXACT_MEMBERS_PER_MEMBERGROUP)
/// ```
///
/// size_t * int, a size_t (1636 at the default BLCKSZ).
pub const MULTIXACT_MEMBERS_PER_PAGE: usize =
    MULTIXACT_MEMBERGROUPS_PER_PAGE * MULTIXACT_MEMBERS_PER_MEMBERGROUP as usize;

/// page in which a member is to be found
///
/// ```c
/// static inline int64
/// MXOffsetToMemberPage(MultiXactOffset offset)
/// {
///     return offset / MULTIXACT_MEMBERS_PER_PAGE;
/// }
/// ```
///
/// uint64 / size_t, computed in the 64-bit unsigned type; the quotient is
/// converted to the int64 result.
#[inline(always)]
pub fn MXOffsetToMemberPage(offset: MultiXactOffset) -> int64 {
    (offset / MULTIXACT_MEMBERS_PER_PAGE as uint64) as int64
}

/// ```c
/// static inline int64
/// MXOffsetToMemberSegment(MultiXactOffset offset)
/// {
///     return MXOffsetToMemberPage(offset) / SLRU_PAGES_PER_SEGMENT;
/// }
/// ```
#[inline(always)]
pub fn MXOffsetToMemberSegment(offset: MultiXactOffset) -> int64 {
    MXOffsetToMemberPage(offset) / SLRU_PAGES_PER_SEGMENT as int64
}

/// Location (byte offset within page) of flag word for a given member
///
/// ```c
/// static inline int
/// MXOffsetToFlagsOffset(MultiXactOffset offset)
/// {
///     MultiXactOffset group = offset / MULTIXACT_MEMBERS_PER_MEMBERGROUP;
///     int         grouponpg = group % MULTIXACT_MEMBERGROUPS_PER_PAGE;
///     int         byteoff = grouponpg * MULTIXACT_MEMBERGROUP_SIZE;
///
///     return byteoff;
/// }
/// ```
///
/// The int divisor is converted to uint64; the remainder (a 64-bit unsigned
/// value below 409) is converted to int; `grouponpg * MULTIXACT_MEMBERGROUP_SIZE`
/// is computed in size_t (below 8192) and converted to int.
#[inline(always)]
pub fn MXOffsetToFlagsOffset(offset: MultiXactOffset) -> core::ffi::c_int {
    let group: MultiXactOffset = offset / MULTIXACT_MEMBERS_PER_MEMBERGROUP as MultiXactOffset;
    let grouponpg: core::ffi::c_int =
        (group % MULTIXACT_MEMBERGROUPS_PER_PAGE as uint64) as core::ffi::c_int;
    let byteoff: core::ffi::c_int =
        (grouponpg as usize).wrapping_mul(MULTIXACT_MEMBERGROUP_SIZE) as core::ffi::c_int;

    byteoff
}

/// ```c
/// static inline int
/// MXOffsetToFlagsBitShift(MultiXactOffset offset)
/// {
///     int         member_in_group = offset % MULTIXACT_MEMBERS_PER_MEMBERGROUP;
///     int         bshift = member_in_group * MXACT_MEMBER_BITS_PER_XACT;
///
///     return bshift;
/// }
/// ```
///
/// The remainder (below 4) is computed in uint64 and converted to int; the
/// product (below 32) is an int.
#[inline(always)]
pub fn MXOffsetToFlagsBitShift(offset: MultiXactOffset) -> core::ffi::c_int {
    let member_in_group: core::ffi::c_int =
        (offset % MULTIXACT_MEMBERS_PER_MEMBERGROUP as MultiXactOffset) as core::ffi::c_int;
    let bshift: core::ffi::c_int = member_in_group * MXACT_MEMBER_BITS_PER_XACT;

    bshift
}

/// Location (byte offset within page) of TransactionId of given member
///
/// ```c
/// static inline int
/// MXOffsetToMemberOffset(MultiXactOffset offset)
/// {
///     int         member_in_group = offset % MULTIXACT_MEMBERS_PER_MEMBERGROUP;
///
///     return MXOffsetToFlagsOffset(offset) +
///         MULTIXACT_FLAGBYTES_PER_GROUP +
///         member_in_group * sizeof(TransactionId);
/// }
/// ```
///
/// The first sum is an int; `member_in_group * sizeof(TransactionId)` is a
/// size_t, so the last addition is computed in size_t (below 8192) and the
/// sum converted to the int result.
#[inline(always)]
pub fn MXOffsetToMemberOffset(offset: MultiXactOffset) -> core::ffi::c_int {
    let member_in_group: core::ffi::c_int =
        (offset % MULTIXACT_MEMBERS_PER_MEMBERGROUP as MultiXactOffset) as core::ffi::c_int;

    ((MXOffsetToFlagsOffset(offset) + MULTIXACT_FLAGBYTES_PER_GROUP) as usize)
        .wrapping_add((member_in_group as usize).wrapping_mul(size_of::<TransactionId>()))
        as core::ffi::c_int
}
