//! Twins of the macros in src/include/utils/selfuncs.h.

use crate::*;

/// Clamp a computed probability estimate (which may suffer from roundoff or
/// estimation errors) to valid range.  Argument must be a float variable.
///
/// ```c
/// #define CLAMP_PROBABILITY(p) \
///     do { \
///         if (p < 0.0) \
///             p = 0.0; \
///         else if (p > 1.0) \
///             p = 1.0; \
///     } while (0)
/// ```
///
/// The C macro assigns to its argument, an lvalue; the twin takes its
/// address.  It is written for a double variable (Selectivity and the
/// other planner estimates), whose comparisons with the double constants
/// involve no conversion.  The C's two tests are kept as written rather
/// than replaced by `f64::clamp`.
#[inline(always)]
#[allow(clippy::manual_clamp)]
pub unsafe fn CLAMP_PROBABILITY(p: *mut f64) {
    if *p < 0.0 {
        *p = 0.0;
    } else if *p > 1.0 {
        *p = 1.0;
    }
}

/// ```c
/// #define ReleaseVariableStats(vardata)  \
///     do { \
///         if (HeapTupleIsValid((vardata).statsTuple)) \
///             (vardata).freefunc((vardata).statsTuple); \
///     } while(0)
/// ```
///
/// The C macro takes the struct itself, an lvalue; the twin takes its
/// address: `ReleaseVariableStats(vardata)` is written
/// `ReleaseVariableStats(&raw mut vardata)`.  The C calls through freefunc
/// without testing it for NULL, and so does the twin.
#[inline(always)]
pub unsafe fn ReleaseVariableStats(vardata: *mut VariableStatData) {
    if HeapTupleIsValid((*vardata).statsTuple) {
        (*vardata).freefunc.unwrap_unchecked()((*vardata).statsTuple);
    }
}
