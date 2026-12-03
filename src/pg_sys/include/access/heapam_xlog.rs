//! Twins of the macros in src/include/access/heapam_xlog.h.

use crate::*;

/// `#define SizeOfHeapTruncate (offsetof(xl_heap_truncate, relids))`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const SizeOfHeapTruncate: usize = core::mem::offset_of!(xl_heap_truncate, relids);
