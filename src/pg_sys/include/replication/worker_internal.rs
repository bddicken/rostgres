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

/* added by e54 */

/// ```c
/// #define isTableSyncWorker(worker) ((worker)->in_use && \
///                                    (worker)->type == WORKERTYPE_TABLESYNC)
/// ```
#[inline(always)]
pub unsafe fn isTableSyncWorker(worker: *mut LogicalRepWorker) -> bool {
    (*worker).in_use && (*worker).type_ == WORKERTYPE_TABLESYNC
}

/// ```c
/// #define isSequenceSyncWorker(worker) ((worker)->in_use && \
///                                       (worker)->type == WORKERTYPE_SEQUENCESYNC)
/// ```
#[inline(always)]
pub unsafe fn isSequenceSyncWorker(worker: *mut LogicalRepWorker) -> bool {
    (*worker).in_use && (*worker).type_ == WORKERTYPE_SEQUENCESYNC
}

/// ```c
/// static inline bool
/// am_tablesync_worker(void)
/// {
///     return isTableSyncWorker(MyLogicalRepWorker);
/// }
/// ```
#[inline(always)]
pub unsafe fn am_tablesync_worker() -> bool {
    isTableSyncWorker(MyLogicalRepWorker)
}

/// ```c
/// static inline bool
/// am_sequencesync_worker(void)
/// {
///     return isSequenceSyncWorker(MyLogicalRepWorker);
/// }
/// ```
#[inline(always)]
pub unsafe fn am_sequencesync_worker() -> bool {
    isSequenceSyncWorker(MyLogicalRepWorker)
}

/* added by e65 */

/// ```c
/// #define isParallelApplyWorker(worker) ((worker)->in_use && \
///                                        (worker)->type == WORKERTYPE_PARALLEL_APPLY)
/// ```
#[inline(always)]
pub unsafe fn isParallelApplyWorker(worker: *mut LogicalRepWorker) -> bool {
    (*worker).in_use && (*worker).type_ == WORKERTYPE_PARALLEL_APPLY
}

/// ```c
/// static inline bool
/// am_leader_apply_worker(void)
/// {
///     Assert(MyLogicalRepWorker->in_use);
///     return (MyLogicalRepWorker->type == WORKERTYPE_APPLY);
/// }
/// ```
#[inline(always)]
pub unsafe fn am_leader_apply_worker() -> bool {
    Assert!((*MyLogicalRepWorker).in_use);
    (*MyLogicalRepWorker).type_ == WORKERTYPE_APPLY
}

/* added by e67 */

/// ```c
/// static inline bool
/// am_parallel_apply_worker(void)
/// {
///     Assert(MyLogicalRepWorker->in_use);
///     return isParallelApplyWorker(MyLogicalRepWorker);
/// }
/// ```
#[inline(always)]
pub unsafe fn am_parallel_apply_worker() -> bool {
    Assert!((*MyLogicalRepWorker).in_use);
    isParallelApplyWorker(MyLogicalRepWorker)
}
