//! Twins of the macros in src/include/utils/tuplesort.h.

use core::ffi::*;

use crate::*;

/// For bounded sort, tuples get pfree'd when they fall outside of the bound.
/// When bounded sorts are not required, we can use a bump context for tuple
/// allocation as there's no risk that pfree will ever be called for a tuple.
/// Define a macro to make it easier for code to figure out if we're using a
/// bump allocator.
///
/// `#define TupleSortUseBumpTupleCxt(opt) (((opt) & TUPLESORT_ALLOWBOUNDED) == 0)`
///
/// Callers pass the int sortopt.
#[inline(always)]
pub fn TupleSortUseBumpTupleCxt(opt: c_int) -> bool {
    (opt & TUPLESORT_ALLOWBOUNDED) == 0
}

/// `#define TuplesortstateGetPublic(state) ((TuplesortPublic *) state)`
#[inline(always)]
pub fn TuplesortstateGetPublic(state: *mut Tuplesortstate) -> *mut TuplesortPublic {
    state as *mut TuplesortPublic
}

/// When using this macro, beware of double evaluation of len
///
/// ```c
/// #define LogicalTapeReadExact(tape, ptr, len) \
///     do { \
///         if (LogicalTapeRead(tape, ptr, len) != (size_t) (len)) \
///             elog(ERROR, "unexpected end of data"); \
///     } while(0)
/// ```
///
/// A macro, not a function, so that the error reports the calling
/// function's name (its `pg_func!`), as the C macro's `__func__` does.  `len`
/// is evaluated twice, as in the C; the caller writes its conversion to
/// size_t, which the C applies implicitly in the call.
#[macro_export]
macro_rules! LogicalTapeReadExact {
    ($tape:expr, $ptr:expr, $len:expr) => {
        if $crate::LogicalTapeRead($tape, ($ptr).cast::<::core::ffi::c_void>(), $len)
            != ($len) as usize
        {
            $crate::elog!(ERROR, "unexpected end of data");
        }
    };
}
