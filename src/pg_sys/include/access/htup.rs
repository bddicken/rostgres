//! Twins of the macros in src/include/access/htup.h.

use core::mem::size_of;

use crate::*;

/// `#define HeapTupleIsValid(tuple) ((tuple) != NULL)`
#[inline(always)]
pub fn HeapTupleIsValid(tuple: HeapTuple) -> bool {
    !tuple.is_null()
}

/// `#define HEAPTUPLESIZE MAXALIGN(sizeof(HeapTupleData))`
///
/// MAXALIGN computes in uintptr_t, so the constant is a size.
pub const HEAPTUPLESIZE: usize = MAXALIGN(size_of::<HeapTupleData>());
