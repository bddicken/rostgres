//! Twins of the macros in src/include/tsearch/dicts/spell.h.

use core::mem::offset_of;

use crate::*;

/// `#define SPNHDRSZ (offsetof(SPNode,data))`
///
/// A size_t, as offsetof is.  In BLOCKLIST: bindgen evaluates it to a bare
/// i32.
pub const SPNHDRSZ: usize = offset_of!(SPNode, data);

/// `#define SPELLHDRSZ (offsetof(SPELL, word))`
///
/// A size_t, as offsetof is.  In BLOCKLIST.
pub const SPELLHDRSZ: usize = offset_of!(SPELL, word);

/// `#define ANHRDSZ (offsetof(AffixNode, data))`
///
/// A size_t, as offsetof is.  In BLOCKLIST.
pub const ANHRDSZ: usize = offset_of!(AffixNode, data);
