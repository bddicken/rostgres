//! Twins of the macros in src/include/access/htup_details.h.

use core::ffi::*;
use core::mem::offset_of;

use crate::*;

/// `#define SizeofHeapTupleHeader offsetof(HeapTupleHeaderData, t_bits)`
pub const SizeofHeapTupleHeader: usize = offset_of!(HeapTupleHeaderData, t_bits);

/// ```c
/// #define HeapTupleHeaderGetNatts(tup) \
///     ((tup)->t_infomask2 & HEAP_NATTS_MASK)
/// ```
///
/// The result is an int: t_infomask2 is a uint16, promoted to int before the
/// mask (`#define HEAP_NATTS_MASK 0x07FF`, an int) is applied.
///
/// The C macro is also applied to a MinimalTuple, which has a field of the
/// same name.  This twin covers the HeapTupleHeader case only, which is all
/// that has been needed so far.
#[inline(always)]
pub unsafe fn HeapTupleHeaderGetNatts(tup: *const HeapTupleHeaderData) -> c_int {
    (*tup).t_infomask2 as c_int & HEAP_NATTS_MASK
}
