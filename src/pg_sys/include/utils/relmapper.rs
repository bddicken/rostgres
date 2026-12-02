//! Twins of the macros in src/include/utils/relmapper.h.

use crate::*;

/// `#define MinSizeOfRelmapUpdate offsetof(xl_relmap_update, data)`
///
/// A size_t in C (BLOCKLIST in build.rs).
pub const MinSizeOfRelmapUpdate: usize = core::mem::offset_of!(xl_relmap_update, data);
