//! Twins of the macros in src/include/access/heapam_xlog.h.

use crate::*;

/// `#define SizeOfHeapTruncate (offsetof(xl_heap_truncate, relids))`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const SizeOfHeapTruncate: usize = core::mem::offset_of!(xl_heap_truncate, relids);

/* added by e32 */

/// `#define SizeOfHeapHeader (offsetof(xl_heap_header, t_hoff) + sizeof(uint8))`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const SizeOfHeapHeader: usize =
    core::mem::offset_of!(xl_heap_header, t_hoff) + core::mem::size_of::<uint8>();

/// `#define SizeOfMultiInsertTuple (offsetof(xl_multi_insert_tuple, t_hoff) + sizeof(uint8))`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const SizeOfMultiInsertTuple: usize =
    core::mem::offset_of!(xl_multi_insert_tuple, t_hoff) + core::mem::size_of::<uint8>();

/// `#define SizeOfHeapPrune (offsetof(xl_heap_prune, flags) + sizeof(uint16))`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const SizeOfHeapPrune: usize =
    core::mem::offset_of!(xl_heap_prune, flags) + core::mem::size_of::<uint16>();

/* added by e55 */

/// `#define SizeOfHeapDelete (offsetof(xl_heap_delete, flags) + sizeof(uint8))`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const SizeOfHeapDelete: usize =
    core::mem::offset_of!(xl_heap_delete, flags) + core::mem::size_of::<uint8>();

/// `#define SizeOfHeapUpdate (offsetof(xl_heap_update, new_offnum) + sizeof(OffsetNumber))`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const SizeOfHeapUpdate: usize =
    core::mem::offset_of!(xl_heap_update, new_offnum) + core::mem::size_of::<OffsetNumber>();
