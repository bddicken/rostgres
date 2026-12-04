//! Twins of the macros in src/include/replication/syncrep.h.

use core::ffi::*;

use crate::*;

/* added by e53 */

/// ```c
/// #define SyncRepRequested() \
///     (max_wal_senders > 0 && synchronous_commit > SYNCHRONOUS_COMMIT_LOCAL_FLUSH)
/// ```
///
/// synchronous_commit is an int; the enum constant is compared as an int.
#[inline(always)]
pub unsafe fn SyncRepRequested() -> bool {
    max_wal_senders > 0 && synchronous_commit > SYNCHRONOUS_COMMIT_LOCAL_FLUSH as c_int
}
