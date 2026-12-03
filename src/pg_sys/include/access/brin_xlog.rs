//! Twins of the macros in src/include/access/brin_xlog.h.
//!
//! Each is a size_t in the C (offsetof and sizeof).

use crate::*;

/// `#define SizeOfBrinCreateIdx (offsetof(xl_brin_createidx, version) + sizeof(uint16))`
pub const SizeOfBrinCreateIdx: usize =
    core::mem::offset_of!(xl_brin_createidx, version) + size_of::<uint16>();

/// `#define SizeOfBrinInsert (offsetof(xl_brin_insert, offnum) + sizeof(OffsetNumber))`
pub const SizeOfBrinInsert: usize =
    core::mem::offset_of!(xl_brin_insert, offnum) + size_of::<OffsetNumber>();

/// `#define SizeOfBrinUpdate (offsetof(xl_brin_update, insert) + SizeOfBrinInsert)`
pub const SizeOfBrinUpdate: usize =
    core::mem::offset_of!(xl_brin_update, insert) + SizeOfBrinInsert;

/// `#define SizeOfBrinSamepageUpdate (sizeof(OffsetNumber))`
pub const SizeOfBrinSamepageUpdate: usize = size_of::<OffsetNumber>();

/// ```c
/// #define SizeOfBrinRevmapExtend    (offsetof(xl_brin_revmap_extend, targetBlk) + \
///                                  sizeof(BlockNumber))
/// ```
pub const SizeOfBrinRevmapExtend: usize =
    core::mem::offset_of!(xl_brin_revmap_extend, targetBlk) + size_of::<BlockNumber>();

/// ```c
/// #define SizeOfBrinDesummarize    (offsetof(xl_brin_desummarize, regOffset) + \
///                                  sizeof(OffsetNumber))
/// ```
pub const SizeOfBrinDesummarize: usize =
    core::mem::offset_of!(xl_brin_desummarize, regOffset) + size_of::<OffsetNumber>();
