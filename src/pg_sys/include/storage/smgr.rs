//! Twins of the macros and inline functions in src/include/storage/smgr.h.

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

/// ```c
/// static inline void
/// smgrwrite(SMgrRelation reln, ForkNumber forknum, BlockNumber blocknum,
///           const void *buffer, bool skipFsync)
/// {
///     smgrwritev(reln, forknum, blocknum, &buffer, 1, skipFsync);
/// }
/// ```
///
/// As in the C, the address passed on is that of the parameter itself.
#[inline(always)]
pub unsafe fn smgrwrite(
    reln: SMgrRelation,
    forknum: ForkNumber,
    blocknum: BlockNumber,
    mut buffer: *const c_void,
    skipFsync: bool,
) {
    smgrwritev(reln, forknum, blocknum, &raw mut buffer, 1, skipFsync);
}

/// ```c
/// #define SmgrIsTemp(smgr) \
///     RelFileLocatorBackendIsTemp((smgr)->smgr_rlocator)
/// ```
#[inline(always)]
pub unsafe fn SmgrIsTemp(smgr: SMgrRelation) -> bool {
    RelFileLocatorBackendIsTemp((*smgr).smgr_rlocator)
}
