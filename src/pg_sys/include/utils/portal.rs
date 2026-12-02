//! Twins of the macros in src/include/utils/portal.h.

use crate::*;

/// `#define PortalIsValid(p) ((p) != NULL)`
#[inline(always)]
pub fn PortalIsValid(p: Portal) -> bool {
    !p.is_null()
}
