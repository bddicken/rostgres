//! Twins of the macros in src/include/pgstat.h.

use core::ffi::*;

use crate::*;

/// ```c
/// #define pgstat_is_ioop_tracked_in_bytes(io_op) \
///     (((unsigned int) (io_op)) < IOOP_NUM_TYPES && \
///      ((unsigned int) (io_op)) >= IOOP_EXTEND)
/// ```
///
/// The int operands are converted to unsigned int by the usual arithmetic
/// conversions.
#[inline(always)]
pub fn pgstat_is_ioop_tracked_in_bytes(io_op: IOOp) -> bool {
    (io_op as c_uint) < IOOP_NUM_TYPES as c_uint && (io_op as c_uint) >= IOOP_EXTEND as c_uint
}

/// ```c
/// #define pgstat_count_buffer_read_time(n) \
///     (pgStatBlockReadTime += (n))
/// ```
///
/// PgStat_Counter is an int64; the addition wraps (-fwrapv).
#[inline(always)]
pub unsafe fn pgstat_count_buffer_read_time(n: PgStat_Counter) {
    pgStatBlockReadTime = pgStatBlockReadTime.wrapping_add(n);
}

/// ```c
/// #define pgstat_count_buffer_write_time(n) \
///     (pgStatBlockWriteTime += (n))
/// ```
#[inline(always)]
pub unsafe fn pgstat_count_buffer_write_time(n: PgStat_Counter) {
    pgStatBlockWriteTime = pgStatBlockWriteTime.wrapping_add(n);
}

/// If stats are enabled, but pending data hasn't been prepared yet, call
/// pgstat_assoc_relation() to do so. See its comment for why this is done
/// separately from pgstat_init_relation().
///
/// ```c
/// #define pgstat_should_count_relation(rel)                           \
///     (likely((rel)->pgstat_info != NULL) ? true :                    \
///      ((rel)->pgstat_enabled ? pgstat_assoc_relation(rel), true : false))
/// ```
#[inline(always)]
pub unsafe fn pgstat_should_count_relation(rel: Relation) -> bool {
    if likely(!(*rel).pgstat_info.is_null()) {
        true
    } else if (*rel).pgstat_enabled {
        pgstat_assoc_relation(rel);
        true
    } else {
        false
    }
}

/// ```c
/// #define pgstat_count_heap_fetch(rel)                                \
///     do {                                                            \
///         if (pgstat_should_count_relation(rel))                      \
///             (rel)->pgstat_info->counts.tuples_fetched++;            \
///     } while (0)
/// ```
///
/// The counter is a PgStat_Counter (int64); the increment wraps (-fwrapv).
#[inline(always)]
pub unsafe fn pgstat_count_heap_fetch(rel: Relation) {
    if pgstat_should_count_relation(rel) {
        (*(*rel).pgstat_info).counts.tuples_fetched =
            (*(*rel).pgstat_info).counts.tuples_fetched.wrapping_add(1);
    }
}

/// ```c
/// #define pgstat_count_index_scan(rel)                                \
///     do {                                                            \
///         if (pgstat_should_count_relation(rel))                      \
///             (rel)->pgstat_info->counts.numscans++;                  \
///     } while (0)
/// ```
///
/// The counter is a PgStat_Counter (int64); the increment wraps (-fwrapv).
#[inline(always)]
pub unsafe fn pgstat_count_index_scan(rel: Relation) {
    if pgstat_should_count_relation(rel) {
        (*(*rel).pgstat_info).counts.numscans =
            (*(*rel).pgstat_info).counts.numscans.wrapping_add(1);
    }
}

/// ```c
/// #define pgstat_count_index_tuples(rel, n)                           \
///     do {                                                            \
///         if (pgstat_should_count_relation(rel))                      \
///             (rel)->pgstat_info->counts.tuples_returned += (n);      \
///     } while (0)
/// ```
///
/// The counter is a PgStat_Counter (int64): `n` is converted to it as the
/// C's `+=` does (callers pass an int or an int64), and the addition wraps
/// (-fwrapv).
#[inline(always)]
pub unsafe fn pgstat_count_index_tuples(rel: Relation, n: PgStat_Counter) {
    if pgstat_should_count_relation(rel) {
        (*(*rel).pgstat_info).counts.tuples_returned =
            (*(*rel).pgstat_info).counts.tuples_returned.wrapping_add(n);
    }
}

/// ```c
/// #define pgstat_count_buffer_read(rel)                               \
///     do {                                                            \
///         if (pgstat_should_count_relation(rel))                      \
///             (rel)->pgstat_info->counts.blocks_fetched++;            \
///     } while (0)
/// ```
///
/// The counter is a PgStat_Counter (int64); the increment wraps (-fwrapv).
#[inline(always)]
pub unsafe fn pgstat_count_buffer_read(rel: Relation) {
    if pgstat_should_count_relation(rel) {
        (*(*rel).pgstat_info).counts.blocks_fetched =
            (*(*rel).pgstat_info).counts.blocks_fetched.wrapping_add(1);
    }
}

/// ```c
/// #define pgstat_count_buffer_hit(rel)                                \
///     do {                                                            \
///         if (pgstat_should_count_relation(rel))                      \
///             (rel)->pgstat_info->counts.blocks_hit++;                \
///     } while (0)
/// ```
///
/// The counter is a PgStat_Counter (int64); the increment wraps (-fwrapv).
#[inline(always)]
pub unsafe fn pgstat_count_buffer_hit(rel: Relation) {
    if pgstat_should_count_relation(rel) {
        (*(*rel).pgstat_info).counts.blocks_hit =
            (*(*rel).pgstat_info).counts.blocks_hit.wrapping_add(1);
    }
}

/// ```c
/// #define pgstat_count_conn_active_time(n) \
///     (pgStatActiveTime += (n))
/// ```
///
/// PgStat_Counter is int64; the addition wraps, as under -fwrapv.
#[inline(always)]
pub unsafe fn pgstat_count_conn_active_time(n: PgStat_Counter) {
    pgStatActiveTime = pgStatActiveTime.wrapping_add(n);
}

/// ```c
/// #define pgstat_count_conn_txn_idle_time(n) \
///     (pgStatTransactionIdleTime += (n))
/// ```
#[inline(always)]
pub unsafe fn pgstat_count_conn_txn_idle_time(n: PgStat_Counter) {
    pgStatTransactionIdleTime = pgStatTransactionIdleTime.wrapping_add(n);
}

/* added by e42 */
/* added by e43 */

/// ```c
/// #define pgstat_count_heap_scan(rel)                                 \
///     do {                                                            \
///         if (pgstat_should_count_relation(rel))                      \
///             (rel)->pgstat_info->counts.numscans++;                  \
///     } while (0)
/// ```
///
/// The counter is a PgStat_Counter (int64); the increment wraps (-fwrapv).
#[inline(always)]
pub unsafe fn pgstat_count_heap_scan(rel: Relation) {
    if pgstat_should_count_relation(rel) {
        (*(*rel).pgstat_info).counts.numscans =
            (*(*rel).pgstat_info).counts.numscans.wrapping_add(1);
    }
}

/// ```c
/// #define pgstat_count_heap_getnext(rel)                              \
///     do {                                                            \
///         if (pgstat_should_count_relation(rel))                      \
///             (rel)->pgstat_info->counts.tuples_returned++;           \
///     } while (0)
/// ```
///
/// The counter is a PgStat_Counter (int64); the increment wraps (-fwrapv).
#[inline(always)]
pub unsafe fn pgstat_count_heap_getnext(rel: Relation) {
    if pgstat_should_count_relation(rel) {
        (*(*rel).pgstat_info).counts.tuples_returned =
            (*(*rel).pgstat_info).counts.tuples_returned.wrapping_add(1);
    }
}
