//! Twins of the macros in src/include/catalog/pg_attribute.h.

use core::mem::{offset_of, size_of};

use crate::*;

/// ```c
/// #define ATTRIBUTE_FIXED_PART_SIZE \
///     (offsetof(FormData_pg_attribute,attcollation) + sizeof(Oid))
/// ```
///
/// A size_t, as offsetof and sizeof are.
pub const ATTRIBUTE_FIXED_PART_SIZE: Size =
    offset_of!(FormData_pg_attribute, attcollation) + size_of::<Oid>();
