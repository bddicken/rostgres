//! Twins of the macros in src/include/storage/standbydefs.h.

use crate::*;

/// `#define MinSizeOfInvalidations offsetof(xl_invalidations, msgs)`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const MinSizeOfInvalidations: usize = core::mem::offset_of!(xl_invalidations, msgs);
