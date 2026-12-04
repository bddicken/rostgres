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
/* added by e43 */

/// `#define SizeOfHeapDelete (offsetof(xl_heap_delete, flags) + sizeof(uint8))`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const SizeOfHeapDelete: usize =
    core::mem::offset_of!(xl_heap_delete, flags) + core::mem::size_of::<uint8>();

/// `#define SizeOfHeapInsert (offsetof(xl_heap_insert, flags) + sizeof(uint8))`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const SizeOfHeapInsert: usize =
    core::mem::offset_of!(xl_heap_insert, flags) + core::mem::size_of::<uint8>();

/// `#define SizeOfHeapMultiInsert offsetof(xl_heap_multi_insert, offsets)`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const SizeOfHeapMultiInsert: usize = core::mem::offset_of!(xl_heap_multi_insert, offsets);

/* added by e51 */

/// `#define SizeOfHeapLock (offsetof(xl_heap_lock, flags) + sizeof(uint8))`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const SizeOfHeapLock: usize =
    core::mem::offset_of!(xl_heap_lock, flags) + core::mem::size_of::<uint8>();

/// `#define SizeOfHeapLockUpdated (offsetof(xl_heap_lock_updated, flags) + sizeof(uint8))`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const SizeOfHeapLockUpdated: usize =
    core::mem::offset_of!(xl_heap_lock_updated, flags) + core::mem::size_of::<uint8>();

/// `#define SizeOfHeapConfirm (offsetof(xl_heap_confirm, offnum) + sizeof(OffsetNumber))`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const SizeOfHeapConfirm: usize =
    core::mem::offset_of!(xl_heap_confirm, offnum) + core::mem::size_of::<OffsetNumber>();

/// `#define MinSizeOfHeapInplace (offsetof(xl_heap_inplace, nmsgs) + sizeof(int))`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const MinSizeOfHeapInplace: usize =
    core::mem::offset_of!(xl_heap_inplace, nmsgs) + core::mem::size_of::<core::ffi::c_int>();

/* the values bindgen gave as int, checked */
const _: () = assert!(SizeOfHeapLock == 8);
const _: () = assert!(SizeOfHeapLockUpdated == 8);
const _: () = assert!(SizeOfHeapConfirm == 2);
const _: () = assert!(MinSizeOfHeapInplace == 20);

/* added by e61 */

/// `#define SizeOfHeapUpdate (offsetof(xl_heap_update, new_offnum) + sizeof(OffsetNumber))`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const SizeOfHeapUpdate: usize =
    core::mem::offset_of!(xl_heap_update, new_offnum) + core::mem::size_of::<OffsetNumber>();

/// `#define SizeOfHeapNewCid (offsetof(xl_heap_new_cid, target_tid) + sizeof(ItemPointerData))`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const SizeOfHeapNewCid: usize =
    core::mem::offset_of!(xl_heap_new_cid, target_tid) + core::mem::size_of::<ItemPointerData>();

/* the values bindgen gave as int, checked */
const _: () = assert!(SizeOfHeapUpdate == 14);
const _: () = assert!(SizeOfHeapNewCid == 34);
