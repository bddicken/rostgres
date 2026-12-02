//! Twins of the macros in src/include/catalog/pg_type.h.

use crate::*;

/// Is this a "true" array type?  (Requires fmgroids.h)
///
/// ```c
/// #define IsTrueArrayType(typeForm)  \
///     (OidIsValid((typeForm)->typelem) && \
///      (typeForm)->typsubscript == F_ARRAY_SUBSCRIPT_HANDLER)
/// ```
///
/// typsubscript is a regproc (an Oid); the int constant is converted to it.
#[inline(always)]
pub unsafe fn IsTrueArrayType(typeForm: *const FormData_pg_type) -> bool {
    OidIsValid((*typeForm).typelem) && (*typeForm).typsubscript == F_ARRAY_SUBSCRIPT_HANDLER as Oid
}

/// ```c
/// #define IsPolymorphicType(typid)  \
///     (IsPolymorphicTypeFamily1(typid) || \
///      IsPolymorphicTypeFamily2(typid))
/// ```
#[inline(always)]
pub fn IsPolymorphicType(typid: Oid) -> bool {
    IsPolymorphicTypeFamily1(typid) || IsPolymorphicTypeFamily2(typid)
}

/// Code not part of polymorphic type resolution should not use these macros:
///
/// ```c
/// #define IsPolymorphicTypeFamily1(typid)  \
///     ((typid) == ANYELEMENTOID || \
///      (typid) == ANYARRAYOID || \
///      (typid) == ANYNONARRAYOID || \
///      (typid) == ANYENUMOID || \
///      (typid) == ANYRANGEOID || \
///      (typid) == ANYMULTIRANGEOID)
/// ```
///
/// The OID constants are plain `int` and are converted to `Oid` for the
/// comparison, as in C.
#[inline(always)]
pub fn IsPolymorphicTypeFamily1(typid: Oid) -> bool {
    typid == ANYELEMENTOID as Oid
        || typid == ANYARRAYOID as Oid
        || typid == ANYNONARRAYOID as Oid
        || typid == ANYENUMOID as Oid
        || typid == ANYRANGEOID as Oid
        || typid == ANYMULTIRANGEOID as Oid
}

/// ```c
/// #define IsPolymorphicTypeFamily2(typid)  \
///     ((typid) == ANYCOMPATIBLEOID || \
///      (typid) == ANYCOMPATIBLEARRAYOID || \
///      (typid) == ANYCOMPATIBLENONARRAYOID || \
///      (typid) == ANYCOMPATIBLERANGEOID || \
///      (typid) == ANYCOMPATIBLEMULTIRANGEOID)
/// ```
#[inline(always)]
pub fn IsPolymorphicTypeFamily2(typid: Oid) -> bool {
    typid == ANYCOMPATIBLEOID as Oid
        || typid == ANYCOMPATIBLEARRAYOID as Oid
        || typid == ANYCOMPATIBLENONARRAYOID as Oid
        || typid == ANYCOMPATIBLERANGEOID as Oid
        || typid == ANYCOMPATIBLEMULTIRANGEOID as Oid
}
