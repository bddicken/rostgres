//! Twins of the macros in src/include/access/attnum.h.

use crate::*;

/// AttributeNumberIsValid
///     True iff the attribute number is valid.
///
/// ```c
/// #define AttributeNumberIsValid(attributeNumber) \
///     ((bool) ((attributeNumber) != InvalidAttrNumber))
/// ```
///
/// Generic: callers pass an AttrNumber or an int, which the comparison
/// computes in int.
#[inline(always)]
pub fn AttributeNumberIsValid<T: Into<core::ffi::c_int>>(attributeNumber: T) -> bool {
    attributeNumber.into() != InvalidAttrNumber as core::ffi::c_int
}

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

/// AttrNumberGetAttrOffset
///      Returns the attribute offset for an attribute number.
///
/// ```c
/// #define AttrNumberGetAttrOffset(attNum) \
/// ( \
///     AssertMacro(AttrNumberIsForUserDefinedAttr(attNum)), \
///     ((attNum) - 1) \
/// )
/// ```
///
/// An AttrNumber is promoted to int by the subtraction, so the C
/// expression is an int.
#[inline(always)]
pub unsafe fn AttrNumberGetAttrOffset(attNum: AttrNumber) -> core::ffi::c_int {
    crate::Assert!(AttrNumberIsForUserDefinedAttr(attNum));
    attNum as core::ffi::c_int - 1
}
