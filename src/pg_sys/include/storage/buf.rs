//! Twins of the macros in src/include/storage/buf.h.

use crate::*;

/// BufferIsInvalid
///     True iff the buffer is invalid.
///
/// `#define BufferIsInvalid(buffer) ((buffer) == InvalidBuffer)`
#[inline(always)]
pub fn BufferIsInvalid(buffer: Buffer) -> bool {
    buffer == InvalidBuffer
}

/// BufferIsLocal
///     True iff the buffer is local (not visible to other backends).
///
/// `#define BufferIsLocal(buffer) ((buffer) < 0)`
#[inline(always)]
pub fn BufferIsLocal(buffer: Buffer) -> bool {
    buffer < 0
}
