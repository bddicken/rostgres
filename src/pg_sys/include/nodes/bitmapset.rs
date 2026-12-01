//! Twins of the macros in src/include/nodes/bitmapset.h.

use crate::*;

/// `#define bms_is_empty(a)  ((a) == NULL)`
#[inline(always)]
pub fn bms_is_empty(a: *const Bitmapset) -> bool {
    a.is_null()
}
