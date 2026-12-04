//! Twins of the inline functions in src/include/pgtar.h.
/* added by e52 */

use crate::*;

/// ```c
/// static inline size_t
/// tarPaddingBytesRequired(size_t len)
/// {
///     return TYPEALIGN(TAR_BLOCK_SIZE, len) - len;
/// }
/// ```
///
/// Compute the number of padding bytes required for an entry in a tar
/// archive.  We must pad out to a multiple of TAR_BLOCK_SIZE.  Since that's
/// a power of 2, we can use TYPEALIGN().
#[inline(always)]
pub fn tarPaddingBytesRequired(len: usize) -> usize {
    TYPEALIGN(TAR_BLOCK_SIZE as usize, len).wrapping_sub(len)
}
