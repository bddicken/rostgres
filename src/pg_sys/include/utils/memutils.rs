//! Twins of the macros in src/include/utils/memutils.h.

use crate::Size;

/// `#define MaxAllocSize ((Size) 0x3fffffff)` /* 1 gigabyte - 1 */
pub const MaxAllocSize: Size = 0x3fffffff;
