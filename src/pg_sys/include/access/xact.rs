//! Twins of the macros in src/include/access/xact.h.

use crate::*;

/// We implement three isolation levels internally.
/// The weakest uses one snapshot per statement;
/// the two stronger levels use one snapshot per database transaction.
/// Serializable uses predicate locks in addition to the snapshot.
/// These macros can be used to determine which implementation to use
/// depending on the prevailing serialization level.
///
/// `#define IsolationUsesXactSnapshot() (XactIsoLevel >= XACT_REPEATABLE_READ)`
///
/// XactIsoLevel and XACT_REPEATABLE_READ are both ints.
#[inline(always)]
pub unsafe fn IsolationUsesXactSnapshot() -> bool {
    XactIsoLevel >= XACT_REPEATABLE_READ
}

/// `#define IsolationIsSerializable() (XactIsoLevel == XACT_SERIALIZABLE)`
///
/// XactIsoLevel and XACT_SERIALIZABLE are both ints.
#[inline(always)]
pub unsafe fn IsolationIsSerializable() -> bool {
    XactIsoLevel == XACT_SERIALIZABLE
}

/// `#define MinSizeOfXactInvals offsetof(xl_xact_invals, msgs)`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const MinSizeOfXactInvals: usize = core::mem::offset_of!(xl_xact_invals, msgs);

/// `#define XACT_FLAGS_ACCESSEDTEMPNAMESPACE (1U << 0)`
///
/// An unsigned int in C (BLOCKLIST in build.rs).
pub const XACT_FLAGS_ACCESSEDTEMPNAMESPACE: core::ffi::c_uint = 1u32 << 0;

/// `#define XACT_FLAGS_ACQUIREDACCESSEXCLUSIVELOCK (1U << 1)`
///
/// An unsigned int in C (BLOCKLIST in build.rs).
pub const XACT_FLAGS_ACQUIREDACCESSEXCLUSIVELOCK: core::ffi::c_uint = 1u32 << 1;

/// `#define XACT_FLAGS_NEEDIMMEDIATECOMMIT (1U << 2)`
///
/// An unsigned int in C (BLOCKLIST in build.rs).
pub const XACT_FLAGS_NEEDIMMEDIATECOMMIT: core::ffi::c_uint = 1u32 << 2;

/// `#define XACT_FLAGS_PIPELINING (1U << 3)`
///
/// An unsigned int in C (BLOCKLIST in build.rs).
pub const XACT_FLAGS_PIPELINING: core::ffi::c_uint = 1u32 << 3;

/* added by e56 */

/// `#define MinSizeOfXactAssignment offsetof(xl_xact_assignment, xsub)`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const MinSizeOfXactAssignment: usize = core::mem::offset_of!(xl_xact_assignment, xsub);

/* added by e60 */

/// `#define XACT_XINFO_HAS_DBINFO (1U << 0)`
///
/// An unsigned int in C (BLOCKLIST in build.rs).
pub const XACT_XINFO_HAS_DBINFO: core::ffi::c_uint = 1u32 << 0;

/// `#define XACT_XINFO_HAS_SUBXACTS (1U << 1)`
///
/// An unsigned int in C (BLOCKLIST in build.rs).
pub const XACT_XINFO_HAS_SUBXACTS: core::ffi::c_uint = 1u32 << 1;

/// `#define XACT_XINFO_HAS_RELFILELOCATORS (1U << 2)`
///
/// An unsigned int in C (BLOCKLIST in build.rs).
pub const XACT_XINFO_HAS_RELFILELOCATORS: core::ffi::c_uint = 1u32 << 2;

/// `#define XACT_XINFO_HAS_INVALS (1U << 3)`
///
/// An unsigned int in C (BLOCKLIST in build.rs).
pub const XACT_XINFO_HAS_INVALS: core::ffi::c_uint = 1u32 << 3;

/// `#define XACT_XINFO_HAS_TWOPHASE (1U << 4)`
///
/// An unsigned int in C (BLOCKLIST in build.rs).
pub const XACT_XINFO_HAS_TWOPHASE: core::ffi::c_uint = 1u32 << 4;

/// `#define XACT_XINFO_HAS_ORIGIN (1U << 5)`
///
/// An unsigned int in C (BLOCKLIST in build.rs).
pub const XACT_XINFO_HAS_ORIGIN: core::ffi::c_uint = 1u32 << 5;

/// `#define XACT_XINFO_HAS_AE_LOCKS (1U << 6)`
///
/// An unsigned int in C (BLOCKLIST in build.rs).
pub const XACT_XINFO_HAS_AE_LOCKS: core::ffi::c_uint = 1u32 << 6;

/// `#define XACT_XINFO_HAS_GID (1U << 7)`
///
/// An unsigned int in C (BLOCKLIST in build.rs).
pub const XACT_XINFO_HAS_GID: core::ffi::c_uint = 1u32 << 7;

/// `#define XACT_XINFO_HAS_DROPPED_STATS (1U << 8)`
///
/// An unsigned int in C (BLOCKLIST in build.rs).
pub const XACT_XINFO_HAS_DROPPED_STATS: core::ffi::c_uint = 1u32 << 8;

/// `#define XACT_COMPLETION_APPLY_FEEDBACK (1U << 29)`
///
/// An unsigned int in C (BLOCKLIST in build.rs).
pub const XACT_COMPLETION_APPLY_FEEDBACK: core::ffi::c_uint = 1u32 << 29;

/// `#define XACT_COMPLETION_UPDATE_RELCACHE_FILE (1U << 30)`
///
/// An unsigned int in C (BLOCKLIST in build.rs).
pub const XACT_COMPLETION_UPDATE_RELCACHE_FILE: core::ffi::c_uint = 1u32 << 30;

/// `#define XACT_COMPLETION_FORCE_SYNC_COMMIT (1U << 31)`
///
/// An unsigned int in C (BLOCKLIST in build.rs).
pub const XACT_COMPLETION_FORCE_SYNC_COMMIT: core::ffi::c_uint = 1u32 << 31;

/// ```c
/// #define XactCompletionApplyFeedback(xinfo) \
///     ((xinfo & XACT_COMPLETION_APPLY_FEEDBACK) != 0)
/// ```
///
/// Every caller passes a uint32 xinfo and uses the result as a truth value.
#[inline(always)]
pub fn XactCompletionApplyFeedback(xinfo: uint32) -> bool {
    (xinfo & XACT_COMPLETION_APPLY_FEEDBACK) != 0
}

/// ```c
/// #define XactCompletionRelcacheInitFileInval(xinfo) \
///     ((xinfo & XACT_COMPLETION_UPDATE_RELCACHE_FILE) != 0)
/// ```
///
/// Every caller passes a uint32 xinfo and uses the result as a truth value.
#[inline(always)]
pub fn XactCompletionRelcacheInitFileInval(xinfo: uint32) -> bool {
    (xinfo & XACT_COMPLETION_UPDATE_RELCACHE_FILE) != 0
}

/// ```c
/// #define XactCompletionForceSyncCommit(xinfo) \
///     ((xinfo & XACT_COMPLETION_FORCE_SYNC_COMMIT) != 0)
/// ```
///
/// Every caller passes a uint32 xinfo and uses the result as a truth value.
#[inline(always)]
pub fn XactCompletionForceSyncCommit(xinfo: uint32) -> bool {
    (xinfo & XACT_COMPLETION_FORCE_SYNC_COMMIT) != 0
}

/// `#define MinSizeOfXactSubxacts offsetof(xl_xact_subxacts, subxacts)`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const MinSizeOfXactSubxacts: usize = core::mem::offset_of!(xl_xact_subxacts, subxacts);

/// `#define MinSizeOfXactRelfileLocators offsetof(xl_xact_relfilelocators, xlocators)`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const MinSizeOfXactRelfileLocators: usize =
    core::mem::offset_of!(xl_xact_relfilelocators, xlocators);

/// `#define MinSizeOfXactStatsItems offsetof(xl_xact_stats_items, items)`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const MinSizeOfXactStatsItems: usize = core::mem::offset_of!(xl_xact_stats_items, items);

/// `#define MinSizeOfXactAbort sizeof(xl_xact_abort)`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const MinSizeOfXactAbort: usize = core::mem::size_of::<xl_xact_abort>();

/* added by s1 */

/// `#define MinSizeOfXactCommit (offsetof(xl_xact_commit, xact_time) + sizeof(TimestampTz))`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const MinSizeOfXactCommit: usize =
    core::mem::offset_of!(xl_xact_commit, xact_time) + core::mem::size_of::<TimestampTz>();
