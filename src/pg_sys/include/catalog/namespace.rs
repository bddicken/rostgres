//! Twins of the macros in src/include/catalog/namespace.h.

use core::ffi::*;

use crate::*;

/// ```c
/// #define RangeVarGetRelid(relation, lockmode, missing_ok) \
///     RangeVarGetRelidExtended(relation, lockmode, \
///                              (missing_ok) ? RVR_MISSING_OK : 0, NULL, NULL)
/// ```
///
/// The conditional is an int (the enum constant and 0), converted to the
/// uint32 parameter.
#[inline(always)]
pub unsafe fn RangeVarGetRelid(
    relation: *const RangeVar,
    lockmode: LOCKMODE,
    missing_ok: bool,
) -> Oid {
    RangeVarGetRelidExtended(
        relation,
        lockmode,
        (if missing_ok {
            RVR_MISSING_OK as c_int
        } else {
            0
        }) as uint32,
        None,
        core::ptr::null_mut(),
    )
}
