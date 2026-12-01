//! Twins of the macros in src/include/access/attnum.h.

use crate::*;

/// AttrNumberIsForUserDefinedAttr
///     True iff the attribute number corresponds to a user defined attribute.
///
/// ```c
/// #define AttrNumberIsForUserDefinedAttr(attributeNumber) \
///     ((bool) ((attributeNumber) > 0))
/// ```
///
/// Callers pass an AttrNumber, which the comparison promotes to int.
#[inline(always)]
pub fn AttrNumberIsForUserDefinedAttr(attributeNumber: AttrNumber) -> bool {
    attributeNumber > 0
}
