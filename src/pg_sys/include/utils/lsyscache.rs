//! Twins of the macros of src/include/utils/lsyscache.h.

use crate::*;

/// `#define type_is_array(typid)  (get_element_type(typid) != InvalidOid)`
#[inline(always)]
pub unsafe fn type_is_array(typid: Oid) -> bool {
    get_element_type(typid) != InvalidOid
}

/// ```c
/// /* type_is_array_domain accepts both plain arrays and domains over arrays */
/// #define type_is_array_domain(typid)  (get_base_element_type(typid) != InvalidOid)
/// ```
#[inline(always)]
pub unsafe fn type_is_array_domain(typid: Oid) -> bool {
    get_base_element_type(typid) != InvalidOid
}
