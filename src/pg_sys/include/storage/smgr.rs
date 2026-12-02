//! Twins of the inline functions in src/include/storage/smgr.h.

use core::ffi::*;

use crate::*;

/// ```c
/// static inline void
/// smgrread(SMgrRelation reln, ForkNumber forknum, BlockNumber blocknum,
///          void *buffer)
/// {
///     smgrreadv(reln, forknum, blocknum, &buffer, 1);
/// }
/// ```
///
/// As in the C, the address passed on is that of the parameter itself.
#[inline(always)]
pub unsafe fn smgrread(
    reln: SMgrRelation,
    forknum: ForkNumber,
    blocknum: BlockNumber,
    mut buffer: *mut c_void,
) {
    smgrreadv(reln, forknum, blocknum, &raw mut buffer, 1);
}
