//! Twins of the inline functions in src/include/nodes/queryjumble.h.

use crate::*;

/// Returns whether query identifier computation has been enabled, either
/// directly in the GUC or by a module when the setting is 'auto'.
///
/// ```c
/// static inline bool
/// IsQueryIdEnabled(void)
/// {
///     if (compute_query_id == COMPUTE_QUERY_ID_OFF)
///         return false;
///     if (compute_query_id == COMPUTE_QUERY_ID_ON)
///         return true;
///     return query_id_enabled;
/// }
/// ```
///
/// compute_query_id is an int and the enumerators are int constants in C;
/// the comparisons are made in int.
#[inline(always)]
pub unsafe fn IsQueryIdEnabled() -> bool {
    if compute_query_id == COMPUTE_QUERY_ID_OFF as core::ffi::c_int {
        return false;
    }
    if compute_query_id == COMPUTE_QUERY_ID_ON as core::ffi::c_int {
        return true;
    }
    query_id_enabled
}
