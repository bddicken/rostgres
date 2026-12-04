//! Twins of the macros in src/include/replication/reorderbuffer.h.

use crate::*;

/* added by e53 */

/// ```c
/// #define rbtxn_is_prepared(txn) \
/// ( \
///     ((txn)->txn_flags & RBTXN_IS_PREPARED) != 0 \
/// )
/// ```
///
/// txn_flags is a uint32 and RBTXN_IS_PREPARED a plain int (0x0040); the
/// `&` is computed in uint32.
#[inline(always)]
pub unsafe fn rbtxn_is_prepared(txn: *const ReorderBufferTXN) -> bool {
    ((*txn).txn_flags & RBTXN_IS_PREPARED as uint32) != 0
}
