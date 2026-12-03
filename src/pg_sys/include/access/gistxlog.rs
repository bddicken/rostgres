//! Twins of the macros in src/include/access/gistxlog.h.

use crate::*;

/// `#define SizeOfGistxlogDelete offsetof(gistxlogDelete, offsets)`
pub const SizeOfGistxlogDelete: usize = core::mem::offset_of!(gistxlogDelete, offsets);

/// `#define SizeOfGistxlogPageDelete (offsetof(gistxlogPageDelete, downlinkOffset) + sizeof(OffsetNumber))`
pub const SizeOfGistxlogPageDelete: usize =
    core::mem::offset_of!(gistxlogPageDelete, downlinkOffset) + size_of::<OffsetNumber>();

/// `#define SizeOfGistxlogPageReuse (offsetof(gistxlogPageReuse, isCatalogRel) + sizeof(bool))`
pub const SizeOfGistxlogPageReuse: usize =
    core::mem::offset_of!(gistxlogPageReuse, isCatalogRel) + size_of::<bool>();
