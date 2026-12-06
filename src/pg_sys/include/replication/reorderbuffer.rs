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

/* added by e69 */

/// ```c
/// #define rbtxn_has_catalog_changes(txn) \
/// ( \
///      ((txn)->txn_flags & RBTXN_HAS_CATALOG_CHANGES) != 0 \
/// )
/// ```
///
/// As rbtxn_is_prepared: the `&` is computed in uint32.
#[inline(always)]
pub unsafe fn rbtxn_has_catalog_changes(txn: *const ReorderBufferTXN) -> bool {
    ((*txn).txn_flags & RBTXN_HAS_CATALOG_CHANGES as uint32) != 0
}

/// ```c
/// #define rbtxn_is_known_subxact(txn) \
/// ( \
///     ((txn)->txn_flags & RBTXN_IS_SUBXACT) != 0 \
/// )
/// ```
#[inline(always)]
pub unsafe fn rbtxn_is_known_subxact(txn: *const ReorderBufferTXN) -> bool {
    ((*txn).txn_flags & RBTXN_IS_SUBXACT as uint32) != 0
}

/// ```c
/// #define rbtxn_is_serialized(txn) \
/// ( \
///     ((txn)->txn_flags & RBTXN_IS_SERIALIZED) != 0 \
/// )
/// ```
#[inline(always)]
pub unsafe fn rbtxn_is_serialized(txn: *const ReorderBufferTXN) -> bool {
    ((*txn).txn_flags & RBTXN_IS_SERIALIZED as uint32) != 0
}

/// ```c
/// #define rbtxn_has_partial_change(txn) \
/// ( \
///     ((txn)->txn_flags & RBTXN_HAS_PARTIAL_CHANGE) != 0 \
/// )
/// ```
#[inline(always)]
pub unsafe fn rbtxn_has_partial_change(txn: *const ReorderBufferTXN) -> bool {
    ((*txn).txn_flags & RBTXN_HAS_PARTIAL_CHANGE as uint32) != 0
}

/// ```c
/// #define rbtxn_has_streamable_change(txn) \
/// ( \
///     ((txn)->txn_flags & RBTXN_HAS_STREAMABLE_CHANGE) != 0 \
/// )
/// ```
#[inline(always)]
pub unsafe fn rbtxn_has_streamable_change(txn: *const ReorderBufferTXN) -> bool {
    ((*txn).txn_flags & RBTXN_HAS_STREAMABLE_CHANGE as uint32) != 0
}

/// ```c
/// #define rbtxn_is_streamed(txn) \
/// ( \
///     ((txn)->txn_flags & RBTXN_IS_STREAMED) != 0 \
/// )
/// ```
#[inline(always)]
pub unsafe fn rbtxn_is_streamed(txn: *const ReorderBufferTXN) -> bool {
    ((*txn).txn_flags & RBTXN_IS_STREAMED as uint32) != 0
}

/// ```c
/// #define rbtxn_sent_prepare(txn) \
/// ( \
///     ((txn)->txn_flags & RBTXN_SENT_PREPARE) != 0 \
/// )
/// ```
#[inline(always)]
pub unsafe fn rbtxn_sent_prepare(txn: *const ReorderBufferTXN) -> bool {
    ((*txn).txn_flags & RBTXN_SENT_PREPARE as uint32) != 0
}

/// ```c
/// #define rbtxn_is_committed(txn) \
/// ( \
///     ((txn)->txn_flags & RBTXN_IS_COMMITTED) != 0 \
/// )
/// ```
#[inline(always)]
pub unsafe fn rbtxn_is_committed(txn: *const ReorderBufferTXN) -> bool {
    ((*txn).txn_flags & RBTXN_IS_COMMITTED as uint32) != 0
}

/// ```c
/// #define rbtxn_is_aborted(txn) \
/// ( \
///     ((txn)->txn_flags & RBTXN_IS_ABORTED) != 0 \
/// )
/// ```
#[inline(always)]
pub unsafe fn rbtxn_is_aborted(txn: *const ReorderBufferTXN) -> bool {
    ((*txn).txn_flags & RBTXN_IS_ABORTED as uint32) != 0
}

/// ```c
/// #define rbtxn_distr_inval_overflowed(txn) \
/// ( \
///     ((txn)->txn_flags & RBTXN_DISTR_INVAL_OVERFLOWED) != 0 \
/// )
/// ```
#[inline(always)]
pub unsafe fn rbtxn_distr_inval_overflowed(txn: *const ReorderBufferTXN) -> bool {
    ((*txn).txn_flags & RBTXN_DISTR_INVAL_OVERFLOWED as uint32) != 0
}

/// ```c
/// #define rbtxn_is_toptxn(txn) \
/// ( \
///     (txn)->toptxn == NULL \
/// )
/// ```
#[inline(always)]
pub unsafe fn rbtxn_is_toptxn(txn: *const ReorderBufferTXN) -> bool {
    (*txn).toptxn.is_null()
}

/// ```c
/// #define rbtxn_is_subtxn(txn) \
/// ( \
///     (txn)->toptxn != NULL \
/// )
/// ```
#[inline(always)]
pub unsafe fn rbtxn_is_subtxn(txn: *const ReorderBufferTXN) -> bool {
    !(*txn).toptxn.is_null()
}

/// ```c
/// #define rbtxn_get_toptxn(txn) \
/// ( \
///     rbtxn_is_subtxn(txn) ? (txn)->toptxn : (txn) \
/// )
/// ```
///
/// Every caller passes a `ReorderBufferTXN *`, so the result is one too.
#[inline(always)]
pub unsafe fn rbtxn_get_toptxn(txn: *mut ReorderBufferTXN) -> *mut ReorderBufferTXN {
    if rbtxn_is_subtxn(txn) {
        (*txn).toptxn
    } else {
        txn
    }
}

/* added by e74 */

/// ```c
/// #define rbtxn_is_serialized_clear(txn) \
/// ( \
///     ((txn)->txn_flags & RBTXN_IS_SERIALIZED_CLEAR) != 0 \
/// )
/// ```
#[inline(always)]
pub unsafe fn rbtxn_is_serialized_clear(txn: *const ReorderBufferTXN) -> bool {
    ((*txn).txn_flags & RBTXN_IS_SERIALIZED_CLEAR as uint32) != 0
}
