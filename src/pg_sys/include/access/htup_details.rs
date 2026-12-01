//! Twins of the macros in src/include/access/htup_details.h.

use core::ffi::*;
use core::mem::offset_of;

use crate::*;

/// `#define SizeofHeapTupleHeader offsetof(HeapTupleHeaderData, t_bits)`
pub const SizeofHeapTupleHeader: usize = offset_of!(HeapTupleHeaderData, t_bits);

/// ```c
/// static inline TransactionId
/// HeapTupleHeaderGetRawXmin(const HeapTupleHeaderData *tup)
/// {
///     return tup->t_choice.t_heap.t_xmin;
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleHeaderGetRawXmin(tup: *const HeapTupleHeaderData) -> TransactionId {
    (*tup).t_choice.t_heap.t_xmin
}

/// ```c
/// static inline TransactionId
/// HeapTupleHeaderGetXmin(const HeapTupleHeaderData *tup)
/// {
///     return HeapTupleHeaderXminFrozen(tup) ?
///         FrozenTransactionId : HeapTupleHeaderGetRawXmin(tup);
/// }
/// ```
#[inline(always)]
pub unsafe fn HeapTupleHeaderGetXmin(tup: *const HeapTupleHeaderData) -> TransactionId {
    if HeapTupleHeaderXminFrozen(tup) {
        FrozenTransactionId
    } else {
        HeapTupleHeaderGetRawXmin(tup)
    }
}

/// ```c
/// static inline bool
/// HeapTupleHeaderXminCommitted(const HeapTupleHeaderData *tup)
/// {
///     return (tup->t_infomask & HEAP_XMIN_COMMITTED) != 0;
/// }
/// ```
///
/// t_infomask is a uint16, promoted to int before the mask (an int) is
/// applied.
#[inline(always)]
pub unsafe fn HeapTupleHeaderXminCommitted(tup: *const HeapTupleHeaderData) -> bool {
    ((*tup).t_infomask as c_int & HEAP_XMIN_COMMITTED) != 0
}

/// ```c
/// static inline bool
/// HeapTupleHeaderXminFrozen(const HeapTupleHeaderData *tup)
/// {
///     return (tup->t_infomask & HEAP_XMIN_FROZEN) == HEAP_XMIN_FROZEN;
/// }
/// ```
///
/// `#define HEAP_XMIN_FROZEN (HEAP_XMIN_COMMITTED|HEAP_XMIN_INVALID)`, an
/// int; t_infomask is promoted to int.
#[inline(always)]
pub unsafe fn HeapTupleHeaderXminFrozen(tup: *const HeapTupleHeaderData) -> bool {
    ((*tup).t_infomask as c_int & HEAP_XMIN_FROZEN) == HEAP_XMIN_FROZEN
}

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

/// GETSTRUCT - given a HeapTuple pointer, return address of the user data
///
/// ```c
/// static inline void *
/// GETSTRUCT(const HeapTupleData *tuple)
/// {
///     return ((char *) (tuple->t_data) + tuple->t_data->t_hoff);
/// }
/// ```
#[inline(always)]
pub unsafe fn GETSTRUCT(tuple: *const HeapTupleData) -> *mut c_void {
    ((*tuple).t_data as *mut c_char).add((*(*tuple).t_data).t_hoff as usize) as *mut c_void
}

/// MaxHeapTupleSize is the maximum allowed size of a heap tuple, including
/// header and MAXALIGN alignment padding.
///
/// `#define MaxHeapTupleSize  (BLCKSZ - MAXALIGN(SizeOfPageHeaderData + sizeof(ItemIdData)))`
///
/// MAXALIGN yields a uintptr_t, so BLCKSZ (an int) is converted to it and
/// the result is a size_t.
pub const MaxHeapTupleSize: Size =
    (BLCKSZ as usize).wrapping_sub(MAXALIGN(SizeOfPageHeaderData + size_of::<ItemIdData>()));
