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
