//! Twins of the static inline functions in src/include/catalog/pg_collation.h.

use core::ffi::*;

use crate::*;

/// ```c
/// static inline const char *
/// collprovider_name(char c)
/// {
///     switch (c)
///     {
///         case COLLPROVIDER_BUILTIN:
///             return "builtin";
///         case COLLPROVIDER_ICU:
///             return "icu";
///         case COLLPROVIDER_LIBC:
///             return "libc";
///         default:
///             return "???";
///     }
/// }
/// ```
#[inline(always)]
pub fn collprovider_name(c: c_char) -> *const c_char {
    match c as c_int {
        x if x == COLLPROVIDER_BUILTIN as c_int => c"builtin".as_ptr(),
        x if x == COLLPROVIDER_ICU as c_int => c"icu".as_ptr(),
        x if x == COLLPROVIDER_LIBC as c_int => c"libc".as_ptr(),
        _ => c"???".as_ptr(),
    }
}
