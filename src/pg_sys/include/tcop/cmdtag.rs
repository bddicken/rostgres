//! Twins of the inline functions in src/include/tcop/cmdtag.h.

use crate::*;

/// ```c
/// static inline void
/// SetQueryCompletion(QueryCompletion *qc, CommandTag commandTag,
///                    uint64 nprocessed)
/// ```
#[inline]
pub unsafe fn SetQueryCompletion(
    qc: *mut QueryCompletion,
    commandTag: CommandTag,
    nprocessed: uint64,
) {
    (*qc).commandTag = commandTag;
    (*qc).nprocessed = nprocessed;
}

/// ```c
/// static inline void
/// CopyQueryCompletion(QueryCompletion *dst, const QueryCompletion *src)
/// ```
#[inline]
pub unsafe fn CopyQueryCompletion(dst: *mut QueryCompletion, src: *const QueryCompletion) {
    (*dst).commandTag = (*src).commandTag;
    (*dst).nprocessed = (*src).nprocessed;
}
