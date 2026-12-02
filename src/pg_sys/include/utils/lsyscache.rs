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

/// `#define TypeIsToastable(typid)    (get_typstorage(typid) != TYPSTORAGE_PLAIN)`
///
/// get_typstorage returns a char; TYPSTORAGE_PLAIN is the character constant
/// 'p' (`#define TYPSTORAGE_PLAIN 'p'`), which bindgen gives as a u8.  Both
/// are promoted to int for the comparison.
#[inline(always)]
pub unsafe fn TypeIsToastable(typid: Oid) -> bool {
    get_typstorage(typid) as core::ffi::c_int != TYPSTORAGE_PLAIN as core::ffi::c_int
}
