//! Twins of the macros in src/include/access/xlogdefs.h.

use crate::*;

/// `#define XLogRecPtrIsValid(r) ((r) != InvalidXLogRecPtr)`
///
/// InvalidXLogRecPtr is a plain int 0; compared with an XLogRecPtr (uint64)
/// it is converted to uint64.  Every caller passes an XLogRecPtr.
#[inline(always)]
pub fn XLogRecPtrIsValid(r: XLogRecPtr) -> bool {
    r != InvalidXLogRecPtr as XLogRecPtr
}
