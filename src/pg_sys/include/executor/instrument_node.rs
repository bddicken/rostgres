//! Twins of the macros and inline functions in
//! src/include/executor/instrument_node.h.

use crate::*;

/// Offset added to plan_node_id to create a second TOC key for per-worker scan
/// instrumentation. Instrumentation and parallel-awareness are independent, so
/// separate DSM chunks let each be allocated and initialized only when needed.
/// In the future, if nodes need more DSM allocations, we would need a more
/// robust system.
///
/// `#define PARALLEL_KEY_SCAN_INSTRUMENT_OFFSET UINT64CONST(0xD000000000000000)`
///
/// A uint64; bindgen gives an i64 (in BLOCKLIST).
pub const PARALLEL_KEY_SCAN_INSTRUMENT_OFFSET: uint64 = 0xD000000000000000;

/// merge IO statistics from 'src' into 'dst'
///
/// ```c
/// static inline void
/// AccumulateIOStats(IOStats *dst, IOStats *src)
/// {
///     dst->prefetch_count += src->prefetch_count;
///     dst->distance_sum += src->distance_sum;
///     if (src->distance_max > dst->distance_max)
///         dst->distance_max = src->distance_max;
///     if (src->distance_capacity > dst->distance_capacity)
///         dst->distance_capacity = src->distance_capacity;
///     dst->wait_count += src->wait_count;
///     dst->io_count += src->io_count;
///     dst->io_nblocks += src->io_nblocks;
///     dst->io_in_progress += src->io_in_progress;
/// }
/// ```
///
/// The uint64 sums wrap, as unsigned arithmetic does in C.
#[inline(always)]
pub unsafe fn AccumulateIOStats(dst: *mut IOStats, src: *mut IOStats) {
    (*dst).prefetch_count = (*dst).prefetch_count.wrapping_add((*src).prefetch_count);
    (*dst).distance_sum = (*dst).distance_sum.wrapping_add((*src).distance_sum);
    if (*src).distance_max > (*dst).distance_max {
        (*dst).distance_max = (*src).distance_max;
    }
    if (*src).distance_capacity > (*dst).distance_capacity {
        (*dst).distance_capacity = (*src).distance_capacity;
    }
    (*dst).wait_count = (*dst).wait_count.wrapping_add((*src).wait_count);
    (*dst).io_count = (*dst).io_count.wrapping_add((*src).io_count);
    (*dst).io_nblocks = (*dst).io_nblocks.wrapping_add((*src).io_nblocks);
    (*dst).io_in_progress = (*dst).io_in_progress.wrapping_add((*src).io_in_progress);
}
