//! Twins of the macros in src/include/parser/parsetree.h.

use core::ffi::*;

use crate::*;

/// rt_fetch
///
/// NB: this will crash and burn if handed an out-of-range RT index
///
/// ```c
/// #define rt_fetch(rangetable_index, rangetable) \
///     ((RangeTblEntry *) list_nth(rangetable, (rangetable_index)-1))
/// ```
///
/// The C macro takes an index of any integer type.  The twin takes an int,
/// the type of a Var's varno and of list_nth's parameter; a caller with an
/// Index (unsigned int) needs a twin of its own, computing in unsigned int.
/// The subtraction wraps, as int arithmetic does under -fwrapv.
#[inline(always)]
pub unsafe fn rt_fetch(rangetable_index: c_int, rangetable: *const List) -> *mut RangeTblEntry {
    list_nth(rangetable, rangetable_index.wrapping_sub(1)) as *mut RangeTblEntry
}
