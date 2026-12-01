//! Twins of the macros in src/include/access/htup.h.

use crate::*;

/// `#define HeapTupleIsValid(tuple) ((tuple) != NULL)`
#[inline(always)]
pub fn HeapTupleIsValid(tuple: HeapTuple) -> bool {
    !tuple.is_null()
}
