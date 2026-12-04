//! Twins of the macros in src/include/access/commit_ts.h.

use crate::*;

/// ```c
/// #define SizeOfCommitTsTruncate  (offsetof(xl_commit_ts_truncate, oldestXid) + \
///                                  sizeof(TransactionId))
/// ```
///
/// A size_t, which bindgen gives as a bare int; blocklisted and defined here.
pub const SizeOfCommitTsTruncate: usize =
    core::mem::offset_of!(xl_commit_ts_truncate, oldestXid) + core::mem::size_of::<TransactionId>();

/* the value the C gives (bindgen evaluated it to 12) */
const _: () = assert!(SizeOfCommitTsTruncate == 12);
