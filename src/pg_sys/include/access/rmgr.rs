//! Twins of the inline functions in src/include/access/rmgr.h.

use core::ffi::*;

use crate::*;

/// ```c
/// static inline bool
/// RmgrIdIsBuiltin(int rmid)
/// {
///     return rmid <= RM_MAX_BUILTIN_ID;
/// }
/// ```
#[inline(always)]
pub fn RmgrIdIsBuiltin(rmid: c_int) -> bool {
    rmid <= RM_MAX_BUILTIN_ID
}

/// ```c
/// static inline bool
/// RmgrIdIsCustom(int rmid)
/// {
///     return rmid >= RM_MIN_CUSTOM_ID && rmid <= RM_MAX_CUSTOM_ID;
/// }
/// ```
#[inline(always)]
pub fn RmgrIdIsCustom(rmid: c_int) -> bool {
    rmid >= RM_MIN_CUSTOM_ID && rmid <= RM_MAX_CUSTOM_ID
}
