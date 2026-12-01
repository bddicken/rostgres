//! Twins of the macros in src/include/tsearch/ts_utils.h.

use core::mem::size_of;

use crate::*;

/// `#define TSQS_SIGLEN (sizeof(TSQuerySign)*BITS_PER_BYTE)`
///
/// BITS_PER_BYTE is an int; multiplied by a size_t, the product is a size_t.
pub const TSQS_SIGLEN: usize = size_of::<TSQuerySign>() * BITS_PER_BYTE as usize;
