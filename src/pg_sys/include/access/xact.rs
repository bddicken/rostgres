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

/* added by e55 */

/// `#define XACT_XINFO_HAS_ORIGIN (1U << 5)`
///
/// An unsigned int in C (BLOCKLIST in build.rs).
pub const XACT_XINFO_HAS_ORIGIN: core::ffi::c_uint = 1u32 << 5;
