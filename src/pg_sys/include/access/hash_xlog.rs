//! Twins of the macros in src/include/access/hash_xlog.h.
//!
//! Every SizeOfHash* is an offsetof plus a sizeof, so a size_t.

use core::mem::{offset_of, size_of};

use crate::*;

/// `#define SizeOfHashInsert (offsetof(xl_hash_insert, offnum) + sizeof(OffsetNumber))`
pub const SizeOfHashInsert: usize = offset_of!(xl_hash_insert, offnum) + size_of::<OffsetNumber>();

/// ```c
/// #define SizeOfHashAddOvflPage \
///     (offsetof(xl_hash_add_ovfl_page, bmpage_found) + sizeof(bool))
/// ```
pub const SizeOfHashAddOvflPage: usize =
    offset_of!(xl_hash_add_ovfl_page, bmpage_found) + size_of::<bool>();

/// ```c
/// #define SizeOfHashSplitAllocPage \
///     (offsetof(xl_hash_split_allocate_page, flags) + sizeof(uint8))
/// ```
pub const SizeOfHashSplitAllocPage: usize =
    offset_of!(xl_hash_split_allocate_page, flags) + size_of::<uint8>();

/// ```c
/// #define SizeOfHashSplitComplete \
///     (offsetof(xl_hash_split_complete, new_bucket_flag) + sizeof(uint16))
/// ```
pub const SizeOfHashSplitComplete: usize =
    offset_of!(xl_hash_split_complete, new_bucket_flag) + size_of::<uint16>();

/// ```c
/// #define SizeOfHashMovePageContents \
///     (offsetof(xl_hash_move_page_contents, is_prim_bucket_same_wrt) + sizeof(bool))
/// ```
pub const SizeOfHashMovePageContents: usize =
    offset_of!(xl_hash_move_page_contents, is_prim_bucket_same_wrt) + size_of::<bool>();

/// ```c
/// #define SizeOfHashSqueezePage \
///     (offsetof(xl_hash_squeeze_page, is_prev_bucket_same_wrt) + sizeof(bool))
/// ```
pub const SizeOfHashSqueezePage: usize =
    offset_of!(xl_hash_squeeze_page, is_prev_bucket_same_wrt) + size_of::<bool>();

/// `#define SizeOfHashDelete (offsetof(xl_hash_delete, is_primary_bucket_page) + sizeof(bool))`
pub const SizeOfHashDelete: usize =
    offset_of!(xl_hash_delete, is_primary_bucket_page) + size_of::<bool>();

/// ```c
/// #define SizeOfHashUpdateMetaPage \
///     (offsetof(xl_hash_update_meta_page, ntuples) + sizeof(double))
/// ```
pub const SizeOfHashUpdateMetaPage: usize =
    offset_of!(xl_hash_update_meta_page, ntuples) + size_of::<f64>();

/// ```c
/// #define SizeOfHashInitMetaPage \
///     (offsetof(xl_hash_init_meta_page, ffactor) + sizeof(uint16))
/// ```
pub const SizeOfHashInitMetaPage: usize =
    offset_of!(xl_hash_init_meta_page, ffactor) + size_of::<uint16>();

/// ```c
/// #define SizeOfHashInitBitmapPage \
///     (offsetof(xl_hash_init_bitmap_page, bmsize) + sizeof(uint16))
/// ```
pub const SizeOfHashInitBitmapPage: usize =
    offset_of!(xl_hash_init_bitmap_page, bmsize) + size_of::<uint16>();

/// `#define SizeOfHashVacuumOnePage offsetof(xl_hash_vacuum_one_page, offsets)`
pub const SizeOfHashVacuumOnePage: usize = offset_of!(xl_hash_vacuum_one_page, offsets);

/* The values the C computes (bindgen's evaluation, before the BLOCKLIST). */
const _: () = assert!(SizeOfHashInsert == 2);
const _: () = assert!(SizeOfHashAddOvflPage == 3);
const _: () = assert!(SizeOfHashSplitAllocPage == 9);
const _: () = assert!(SizeOfHashSplitComplete == 4);
const _: () = assert!(SizeOfHashMovePageContents == 3);
const _: () = assert!(SizeOfHashSqueezePage == 12);
const _: () = assert!(SizeOfHashDelete == 2);
const _: () = assert!(SizeOfHashUpdateMetaPage == 8);
const _: () = assert!(SizeOfHashInitMetaPage == 14);
const _: () = assert!(SizeOfHashInitBitmapPage == 2);
const _: () = assert!(SizeOfHashVacuumOnePage == 8);
