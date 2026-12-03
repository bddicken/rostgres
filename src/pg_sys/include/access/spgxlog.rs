//! Twins of the macros in src/include/access/spgxlog.h.
//!
//! Each `SizeOfSpgxlog...` is an `offsetof`, a size_t, which bindgen would
//! give as a bare int; they are blocklisted and defined here.

use crate::*;

/// `#define SizeOfSpgxlogMoveLeafs offsetof(spgxlogMoveLeafs, offsets)`
pub const SizeOfSpgxlogMoveLeafs: usize = core::mem::offset_of!(spgxlogMoveLeafs, offsets);

/// `#define SizeOfSpgxlogPickSplit offsetof(spgxlogPickSplit, offsets)`
pub const SizeOfSpgxlogPickSplit: usize = core::mem::offset_of!(spgxlogPickSplit, offsets);

/// `#define SizeOfSpgxlogVacuumLeaf offsetof(spgxlogVacuumLeaf, offsets)`
pub const SizeOfSpgxlogVacuumLeaf: usize = core::mem::offset_of!(spgxlogVacuumLeaf, offsets);

/// `#define SizeOfSpgxlogVacuumRoot offsetof(spgxlogVacuumRoot, offsets)`
pub const SizeOfSpgxlogVacuumRoot: usize = core::mem::offset_of!(spgxlogVacuumRoot, offsets);

/// `#define SizeOfSpgxlogVacuumRedirect offsetof(spgxlogVacuumRedirect, offsets)`
pub const SizeOfSpgxlogVacuumRedirect: usize =
    core::mem::offset_of!(spgxlogVacuumRedirect, offsets);
