//! Twins of the inline functions in src/include/replication/worker_internal.h.

use crate::*;

/// ```c
/// static inline LogicalRepWorkerType
/// get_logical_worker_type(void)
/// {
///     Assert(MyLogicalRepWorker->in_use);
///     return MyLogicalRepWorker->type;
/// }
/// ```
#[inline(always)]
pub unsafe fn get_logical_worker_type() -> LogicalRepWorkerType {
    Assert!((*MyLogicalRepWorker).in_use);
    (*MyLogicalRepWorker).type_
}
