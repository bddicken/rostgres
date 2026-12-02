//! Twins of the macros in src/include/lib/dshash.h.

use core::ffi::*;

use crate::*;

/// `#define DSHASH_HANDLE_INVALID ((dshash_table_handle) InvalidDsaPointer)`
pub const DSHASH_HANDLE_INVALID: dshash_table_handle = InvalidDsaPointer as dshash_table_handle;

/// ```c
/// #define dshash_find_or_insert(hash_table, key, found) \
///     dshash_find_or_insert_extended(hash_table, key, found, 0)
/// ```
#[inline(always)]
pub unsafe fn dshash_find_or_insert(
    hash_table: *mut dshash_table,
    key: *const c_void,
    found: *mut bool,
) -> *mut c_void {
    dshash_find_or_insert_extended(hash_table, key, found, 0)
}
