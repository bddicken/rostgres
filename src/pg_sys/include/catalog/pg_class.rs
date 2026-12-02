//! Twins of the macros in src/include/catalog/pg_class.h.
//!
//! The RELKIND_xxx constants are character literals.  The bindings carry
//! each as a `u8`; in C it is an `int`.  Compared with a `char`, either
//! gives the same answer, since all of them are ASCII.

use core::ffi::*;

use crate::*;

/// Size of fixed part of pg_class tuples, not counting var-length fields
///
/// ```c
/// #define CLASS_TUPLE_SIZE \
///      (offsetof(FormData_pg_class,relminmxid) + sizeof(TransactionId))
/// ```
pub const CLASS_TUPLE_SIZE: usize =
    core::mem::offset_of!(FormData_pg_class, relminmxid) + core::mem::size_of::<TransactionId>();

/// Relation kinds that have physical storage. These relations normally have
/// relfilenode set to non-zero, but it can also be zero if the relation is
/// mapped.
///
/// ```c
/// #define RELKIND_HAS_STORAGE(relkind) \
///     ((relkind) == RELKIND_RELATION || \
///      (relkind) == RELKIND_INDEX || \
///      (relkind) == RELKIND_SEQUENCE || \
///      (relkind) == RELKIND_TOASTVALUE || \
///      (relkind) == RELKIND_MATVIEW)
/// ```
#[inline(always)]
pub fn RELKIND_HAS_STORAGE(relkind: c_char) -> bool {
    relkind == RELKIND_RELATION as c_char
        || relkind == RELKIND_INDEX as c_char
        || relkind == RELKIND_SEQUENCE as c_char
        || relkind == RELKIND_TOASTVALUE as c_char
        || relkind == RELKIND_MATVIEW as c_char
}

/// ```c
/// #define RELKIND_HAS_PARTITIONS(relkind) \
///     ((relkind) == RELKIND_PARTITIONED_TABLE || \
///      (relkind) == RELKIND_PARTITIONED_INDEX)
/// ```
#[inline(always)]
pub fn RELKIND_HAS_PARTITIONS(relkind: c_char) -> bool {
    relkind == RELKIND_PARTITIONED_TABLE as c_char || relkind == RELKIND_PARTITIONED_INDEX as c_char
}

/// Relation kinds that support tablespaces: All relation kinds with storage
/// support tablespaces, except that we don't support moving sequences around
/// into different tablespaces.  Partitioned tables and indexes don't have
/// physical storage, but they have a tablespace settings so that their
/// children can inherit it.
///
/// ```c
/// #define RELKIND_HAS_TABLESPACE(relkind) \
///     ((RELKIND_HAS_STORAGE(relkind) || RELKIND_HAS_PARTITIONS(relkind)) \
///      && (relkind) != RELKIND_SEQUENCE)
/// ```
#[inline(always)]
pub fn RELKIND_HAS_TABLESPACE(relkind: c_char) -> bool {
    (RELKIND_HAS_STORAGE(relkind) || RELKIND_HAS_PARTITIONS(relkind))
        && relkind != RELKIND_SEQUENCE as c_char
}

/// Relation kinds with a table access method (rd_tableam).
///
/// ```c
/// #define RELKIND_HAS_TABLE_AM(relkind) \
///     ((relkind) == RELKIND_RELATION || \
///      (relkind) == RELKIND_TOASTVALUE || \
///      (relkind) == RELKIND_MATVIEW)
/// ```
#[inline(always)]
pub fn RELKIND_HAS_TABLE_AM(relkind: c_char) -> bool {
    relkind == RELKIND_RELATION as c_char
        || relkind == RELKIND_TOASTVALUE as c_char
        || relkind == RELKIND_MATVIEW as c_char
}

/// Relation kinds with a rowtype.
///
/// ```c
/// #define RELKIND_HAS_ROWTYPE(relkind) \
///     ((relkind) == RELKIND_RELATION || \
///      (relkind) == RELKIND_VIEW || \
///      (relkind) == RELKIND_MATVIEW || \
///      (relkind) == RELKIND_COMPOSITE_TYPE || \
///      (relkind) == RELKIND_FOREIGN_TABLE || \
///      (relkind) == RELKIND_PARTITIONED_TABLE)
/// ```
#[inline(always)]
pub fn RELKIND_HAS_ROWTYPE(relkind: c_char) -> bool {
    relkind == RELKIND_RELATION as c_char
        || relkind == RELKIND_VIEW as c_char
        || relkind == RELKIND_MATVIEW as c_char
        || relkind == RELKIND_COMPOSITE_TYPE as c_char
        || relkind == RELKIND_FOREIGN_TABLE as c_char
        || relkind == RELKIND_PARTITIONED_TABLE as c_char
}
