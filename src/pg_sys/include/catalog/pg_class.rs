//! Twins of the macros in src/include/catalog/pg_class.h.
//!
//! The RELKIND_xxx constants are character literals.  The bindings carry
//! each as a `u8`; in C it is an `int`.  Compared with a `char`, either
//! gives the same answer, since all of them are ASCII.

use core::ffi::*;

use crate::*;

/// ```c
/// #define RELKIND_HAS_PARTITIONS(relkind) \
///     ((relkind) == RELKIND_PARTITIONED_TABLE || \
///      (relkind) == RELKIND_PARTITIONED_INDEX)
/// ```
#[inline(always)]
pub fn RELKIND_HAS_PARTITIONS(relkind: c_char) -> bool {
    relkind == RELKIND_PARTITIONED_TABLE as c_char || relkind == RELKIND_PARTITIONED_INDEX as c_char
}
