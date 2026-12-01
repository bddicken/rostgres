//! Twins of the macros in src/include/tsearch/dicts/regis.h.

use core::mem::offset_of;

use crate::*;

/// `#define RNHDRSZ (offsetof(RegisNode,data))`
///
/// offsetof yields a size_t.
pub const RNHDRSZ: usize = offset_of!(RegisNode, data);
