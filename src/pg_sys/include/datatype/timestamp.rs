//! Twins of the macros in src/include/datatype/timestamp.h.
//!
//! DT_NOBEGIN and DT_NOEND are PG_INT64_MIN and PG_INT64_MAX, which the
//! bindings carry as `i64`, the type they have in C.

use crate::*;

/// `#define TIMESTAMP_IS_NOBEGIN(j) ((j) == DT_NOBEGIN)`
#[inline(always)]
pub fn TIMESTAMP_IS_NOBEGIN(j: Timestamp) -> bool {
    j == DT_NOBEGIN
}

/// `#define TIMESTAMP_IS_NOEND(j) ((j) == DT_NOEND)`
#[inline(always)]
pub fn TIMESTAMP_IS_NOEND(j: Timestamp) -> bool {
    j == DT_NOEND
}
