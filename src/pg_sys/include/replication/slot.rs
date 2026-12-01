//! Twins of the macros in src/include/replication/slot.h.

use crate::*;

/// `#define SlotIsLogical(slot) ((slot)->data.database != InvalidOid)`
#[inline(always)]
pub unsafe fn SlotIsLogical(slot: *const ReplicationSlot) -> bool {
    (*slot).data.database != InvalidOid
}
