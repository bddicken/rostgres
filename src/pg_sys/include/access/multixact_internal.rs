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
