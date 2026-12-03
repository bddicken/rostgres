//! Twins of the macros in src/include/access/brin_tuple.h.

use core::ffi::*;

use crate::*;

/// `#define SizeOfBrinTuple (offsetof(BrinTuple, bt_info) + sizeof(uint8))`
///
/// A size_t.
pub const SizeOfBrinTuple: usize = core::mem::offset_of!(BrinTuple, bt_info) + size_of::<uint8>();

/// `#define BrinTupleDataOffset(tup) ((Size) (((BrinTuple *) (tup))->bt_info & BRIN_OFFSET_MASK))`
#[inline(always)]
pub unsafe fn BrinTupleDataOffset(tup: *const BrinTuple) -> Size {
    ((*tup).bt_info as c_int & BRIN_OFFSET_MASK as c_int) as Size
}

/// `#define BrinTupleHasNulls(tup) (((((BrinTuple *) (tup))->bt_info & BRIN_NULLS_MASK)) != 0)`
#[inline(always)]
pub unsafe fn BrinTupleHasNulls(tup: *const BrinTuple) -> bool {
    ((*tup).bt_info as c_int & BRIN_NULLS_MASK as c_int) != 0
}

/// `#define BrinTupleIsPlaceholder(tup) (((((BrinTuple *) (tup))->bt_info & BRIN_PLACEHOLDER_MASK)) != 0)`
#[inline(always)]
pub unsafe fn BrinTupleIsPlaceholder(tup: *const BrinTuple) -> bool {
    ((*tup).bt_info as c_int & BRIN_PLACEHOLDER_MASK as c_int) != 0
}

/// `#define BrinTupleIsEmptyRange(tup) (((((BrinTuple *) (tup))->bt_info & BRIN_EMPTY_RANGE_MASK)) != 0)`
#[inline(always)]
pub unsafe fn BrinTupleIsEmptyRange(tup: *const BrinTuple) -> bool {
    ((*tup).bt_info as c_int & BRIN_EMPTY_RANGE_MASK as c_int) != 0
}
