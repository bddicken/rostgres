//! Twins of the macros in src/include/replication/slot.h.

use crate::*;

/// `#define SlotIsLogical(slot) ((slot)->data.database != InvalidOid)`
#[inline(always)]
pub unsafe fn SlotIsLogical(slot: *const ReplicationSlot) -> bool {
    (*slot).data.database != InvalidOid
}

/* added by e54 */

/// `#define SlotIsPhysical(slot) ((slot)->data.database == InvalidOid)`
#[inline(always)]
pub unsafe fn SlotIsPhysical(slot: *const ReplicationSlot) -> bool {
    (*slot).data.database == InvalidOid
}

/* added by e59 */

/// Set slot's inactive_since property unless it was previously invalidated.
///
/// ```c
/// static inline void
/// ReplicationSlotSetInactiveSince(ReplicationSlot *s, TimestampTz ts,
///                                 bool acquire_lock)
/// {
///     if (acquire_lock)
///         SpinLockAcquire(&s->mutex);
///
///     if (s->data.invalidated == RS_INVAL_NONE)
///         s->inactive_since = ts;
///
///     if (acquire_lock)
///         SpinLockRelease(&s->mutex);
/// }
/// ```
#[inline(always)]
pub unsafe fn ReplicationSlotSetInactiveSince(
    s: *mut ReplicationSlot,
    ts: TimestampTz,
    acquire_lock: bool,
) {
    if acquire_lock {
        SpinLockAcquire(&raw mut (*s).mutex);
    }

    if (*s).data.invalidated == RS_INVAL_NONE {
        (*s).inactive_since = ts;
    }

    if acquire_lock {
        SpinLockRelease(&raw mut (*s).mutex);
    }
}
