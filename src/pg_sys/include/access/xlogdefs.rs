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

/// `#define XLogRecPtrIsInvalid(r) ((r) == InvalidXLogRecPtr)`
///
/// As for XLogRecPtrIsValid, InvalidXLogRecPtr is converted to uint64.
#[inline(always)]
pub fn XLogRecPtrIsInvalid(r: XLogRecPtr) -> bool {
    r == InvalidXLogRecPtr as XLogRecPtr
}

/* added by e46 */

/// `#define FirstNormalUnloggedLSN ((XLogRecPtr) 1000)`
pub const FirstNormalUnloggedLSN: XLogRecPtr = 1000 as XLogRecPtr;
