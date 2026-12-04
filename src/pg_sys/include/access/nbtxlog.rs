//! Twins of the macros in src/include/access/nbtxlog.h.
//!
//! Each `SizeOfBtree...` is an `offsetof` plus a `sizeof`, a size_t, which
//! bindgen would give as a bare int; they are blocklisted and defined here.
//! The `XLOG_BTREE_*` record kinds are plain int literals and come from
//! bindgen.

use crate::*;

/// `#define SizeOfBtreeInsert (offsetof(xl_btree_insert, offnum) + sizeof(OffsetNumber))`
pub const SizeOfBtreeInsert: usize =
    core::mem::offset_of!(xl_btree_insert, offnum) + size_of::<OffsetNumber>();

/// `#define SizeOfBtreeSplit (offsetof(xl_btree_split, postingoff) + sizeof(uint16))`
pub const SizeOfBtreeSplit: usize =
    core::mem::offset_of!(xl_btree_split, postingoff) + size_of::<uint16>();

/// `#define SizeOfBtreeDedup (offsetof(xl_btree_dedup, nintervals) + sizeof(uint16))`
pub const SizeOfBtreeDedup: usize =
    core::mem::offset_of!(xl_btree_dedup, nintervals) + size_of::<uint16>();

/// `#define SizeOfBtreeReusePage (offsetof(xl_btree_reuse_page, isCatalogRel) + sizeof(bool))`
pub const SizeOfBtreeReusePage: usize =
    core::mem::offset_of!(xl_btree_reuse_page, isCatalogRel) + size_of::<bool>();

/// `#define SizeOfBtreeVacuum (offsetof(xl_btree_vacuum, nupdated) + sizeof(uint16))`
pub const SizeOfBtreeVacuum: usize =
    core::mem::offset_of!(xl_btree_vacuum, nupdated) + size_of::<uint16>();

/// `#define SizeOfBtreeDelete (offsetof(xl_btree_delete, isCatalogRel) + sizeof(bool))`
pub const SizeOfBtreeDelete: usize =
    core::mem::offset_of!(xl_btree_delete, isCatalogRel) + size_of::<bool>();

/// `#define SizeOfBtreeUpdate (offsetof(xl_btree_update, ndeletedtids) + sizeof(uint16))`
pub const SizeOfBtreeUpdate: usize =
    core::mem::offset_of!(xl_btree_update, ndeletedtids) + size_of::<uint16>();

/// ```c
/// #define SizeOfBtreeMarkPageHalfDead (offsetof(xl_btree_mark_page_halfdead, topparent) + sizeof(BlockNumber))
/// ```
pub const SizeOfBtreeMarkPageHalfDead: usize =
    core::mem::offset_of!(xl_btree_mark_page_halfdead, topparent) + size_of::<BlockNumber>();

/// ```c
/// #define SizeOfBtreeUnlinkPage (offsetof(xl_btree_unlink_page, leaftopparent) + sizeof(BlockNumber))
/// ```
pub const SizeOfBtreeUnlinkPage: usize =
    core::mem::offset_of!(xl_btree_unlink_page, leaftopparent) + size_of::<BlockNumber>();

/// `#define SizeOfBtreeNewroot (offsetof(xl_btree_newroot, level) + sizeof(uint32))`
pub const SizeOfBtreeNewroot: usize =
    core::mem::offset_of!(xl_btree_newroot, level) + size_of::<uint32>();

/* The sizes nbtxlog.h's structs have in C (checked against the oracle's headers). */
const _: () = assert!(SizeOfBtreeInsert == 2);
const _: () = assert!(SizeOfBtreeSplit == 10);
const _: () = assert!(SizeOfBtreeDedup == 2);
const _: () = assert!(SizeOfBtreeReusePage == 25);
const _: () = assert!(SizeOfBtreeVacuum == 4);
const _: () = assert!(SizeOfBtreeDelete == 9);
const _: () = assert!(SizeOfBtreeUpdate == 2);
const _: () = assert!(SizeOfBtreeMarkPageHalfDead == 20);
const _: () = assert!(SizeOfBtreeUnlinkPage == 36);
const _: () = assert!(SizeOfBtreeNewroot == 8);
