//! Twins of the macros in src/include/executor/hashjoin.h.

use core::ffi::*;

use crate::*;

/// `#define HJTUPLE_OVERHEAD  MAXALIGN(sizeof(HashJoinTupleData))`
///
/// A uintptr_t, as MAXALIGN gives.
pub const HJTUPLE_OVERHEAD: usize = MAXALIGN(core::mem::size_of::<HashJoinTupleData>());

/// ```c
/// #define HJTUPLE_MINTUPLE(hjtup)  \
///     ((MinimalTuple) ((char *) (hjtup) + HJTUPLE_OVERHEAD))
/// ```
#[inline(always)]
pub unsafe fn HJTUPLE_MINTUPLE<T>(hjtup: *const T) -> MinimalTuple {
    (hjtup as *mut c_char).add(HJTUPLE_OVERHEAD) as MinimalTuple
}

/// `#define SKEW_BUCKET_OVERHEAD  MAXALIGN(sizeof(HashSkewBucket))`
///
/// A uintptr_t, as MAXALIGN gives.
pub const SKEW_BUCKET_OVERHEAD: usize = MAXALIGN(core::mem::size_of::<HashSkewBucket>());

/// `#define HASH_CHUNK_SIZE  ((Size) (32 * 1024))`
pub const HASH_CHUNK_SIZE: Size = (32 * 1024) as Size;

/// `#define HASH_CHUNK_HEADER_SIZE  MAXALIGN(sizeof(HashMemoryChunkData))`
///
/// A uintptr_t, as MAXALIGN gives.
pub const HASH_CHUNK_HEADER_SIZE: usize = MAXALIGN(core::mem::size_of::<HashMemoryChunkData>());

/// `#define HASH_CHUNK_DATA(hc)  (((char *) (hc)) + HASH_CHUNK_HEADER_SIZE)`
#[inline(always)]
pub unsafe fn HASH_CHUNK_DATA<T>(hc: *const T) -> *mut c_char {
    (hc as *mut c_char).add(HASH_CHUNK_HEADER_SIZE)
}

/// tuples exceeding HASH_CHUNK_THRESHOLD bytes are put in their own chunk
///
/// `#define HASH_CHUNK_THRESHOLD  (HASH_CHUNK_SIZE / 4)`
///
/// A Size, as HASH_CHUNK_SIZE is.
pub const HASH_CHUNK_THRESHOLD: Size = HASH_CHUNK_SIZE / 4;

/// Accessor for inner batch tuplestore following a ParallelHashJoinBatch.
///
/// ```c
/// #define ParallelHashJoinBatchInner(batch)                           \
///     ((SharedTuplestore *)                                           \
///      ((char *) (batch) + MAXALIGN(sizeof(ParallelHashJoinBatch))))
/// ```
#[inline(always)]
pub unsafe fn ParallelHashJoinBatchInner<T>(batch: *const T) -> *mut SharedTuplestore {
    (batch as *mut c_char).add(MAXALIGN(core::mem::size_of::<ParallelHashJoinBatch>()))
        as *mut SharedTuplestore
}

/// Accessor for outer batch tuplestore following a ParallelHashJoinBatch.
///
/// ```c
/// #define ParallelHashJoinBatchOuter(batch, nparticipants) \
///     ((SharedTuplestore *)                                               \
///      ((char *) ParallelHashJoinBatchInner(batch) +                      \
///       MAXALIGN(sts_estimate(nparticipants))))
/// ```
#[inline(always)]
pub unsafe fn ParallelHashJoinBatchOuter<T>(
    batch: *const T,
    nparticipants: c_int,
) -> *mut SharedTuplestore {
    (ParallelHashJoinBatchInner(batch) as *mut c_char).add(MAXALIGN(sts_estimate(nparticipants)))
        as *mut SharedTuplestore
}

/// Total size of a ParallelHashJoinBatch and tuplestores.
///
/// ```c
/// #define EstimateParallelHashJoinBatch(hashtable)                        \
///     (MAXALIGN(sizeof(ParallelHashJoinBatch)) +                          \
///      MAXALIGN(sts_estimate((hashtable)->parallel_state->nparticipants)) * 2)
/// ```
///
/// A uintptr_t, as MAXALIGN gives; the int 2 is converted to it.
#[inline(always)]
pub unsafe fn EstimateParallelHashJoinBatch(hashtable: HashJoinTable) -> usize {
    MAXALIGN(core::mem::size_of::<ParallelHashJoinBatch>()).wrapping_add(
        MAXALIGN(sts_estimate((*(*hashtable).parallel_state).nparticipants)).wrapping_mul(2),
    )
}

/// Accessor for the nth ParallelHashJoinBatch given the base.
///
/// ```c
/// #define NthParallelHashJoinBatch(base, n)                               \
///     ((ParallelHashJoinBatch *)                                          \
///      ((char *) (base) +                                                 \
///       EstimateParallelHashJoinBatch(hashtable) *  (n)))
/// ```
///
/// The macro uses a variable `hashtable` of the caller's scope; the twin
/// takes it explicitly, as the first argument.  `n` (an int at every call)
/// is converted to the uintptr_t of the product.
#[inline(always)]
pub unsafe fn NthParallelHashJoinBatch<T>(
    hashtable: HashJoinTable,
    base: *const T,
    n: c_int,
) -> *mut ParallelHashJoinBatch {
    (base as *mut c_char).add(EstimateParallelHashJoinBatch(hashtable).wrapping_mul(n as usize))
        as *mut ParallelHashJoinBatch
}

/// `#define PHJ_GROW_BATCHES_PHASE(n)  ((n) % 5)  /* circular phases */`
///
/// `n` is the int phase number BarrierAttach and BarrierPhase return.
#[inline(always)]
pub fn PHJ_GROW_BATCHES_PHASE(n: c_int) -> c_int {
    n.wrapping_rem(5)
}

/// `#define PHJ_GROW_BUCKETS_PHASE(n)  ((n) % 3)  /* circular phases */`
///
/// `n` is the int phase number BarrierAttach and BarrierPhase return.
#[inline(always)]
pub fn PHJ_GROW_BUCKETS_PHASE(n: c_int) -> c_int {
    n.wrapping_rem(3)
}
