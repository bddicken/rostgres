//! Twins of the macros in src/include/catalog/pg_aggregate.h.
//!
//! The AGGKIND_xxx constants are character literals.  The bindings carry
//! each as a `u8`; in C it is an `int`.  Compared with a `char` promoted to
//! `int`, either gives the same answer, since all of them are ASCII.

use core::ffi::*;

use crate::*;

/// Use this macro to test for "ordered-set agg including hypothetical case".
///
/// `#define AGGKIND_IS_ORDERED_SET(kind)  ((kind) != AGGKIND_NORMAL)`
#[inline(always)]
pub fn AGGKIND_IS_ORDERED_SET(kind: c_char) -> bool {
    kind as c_int != AGGKIND_NORMAL as c_int
}
