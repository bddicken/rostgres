//! Twins of the macros in src/include/access/heaptoast.h.

use crate::*;

/// If an index value is larger than TOAST_INDEX_TARGET, we will try to
/// compress it (we can't move it out-of-line, however).  Note that this
/// number is per-datum, not per-tuple, for simplicity in index_form_tuple().
///
/// `#define TOAST_INDEX_TARGET (MaxHeapTupleSize / 16)`
///
/// A size_t, as MaxHeapTupleSize is.
pub const TOAST_INDEX_TARGET: Size = MaxHeapTupleSize / 16;
