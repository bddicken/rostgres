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
/// address.  The variable is a double (Selectivity and the other planner
/// estimates) or a float (array_selfuncs.c).  A float is converted to
/// double for the comparisons with the double constants, and the constant
/// assigned is converted to float; the twin is generic so that each use
/// makes exactly the conversions the macro makes there.  The C's two tests
/// are kept as written rather than replaced by `f64::clamp`.
#[inline(always)]
#[allow(clippy::manual_clamp)]
pub unsafe fn CLAMP_PROBABILITY<T: ClampProbabilityVar>(p: *mut T) {
    if (*p).to_double() < 0.0 {
        *p = T::from_double(0.0);
    } else if (*p).to_double() > 1.0 {
        *p = T::from_double(1.0);
    }
}

/// The types of variable CLAMP_PROBABILITY is applied to, with the
/// conversions C makes between each of them and the double constants of
/// the macro.
pub trait ClampProbabilityVar: Copy {
    /// The variable's value, converted to double for a comparison.
    fn to_double(self) -> f64;
    /// A double constant, converted to the variable's type by assignment.
    fn from_double(v: f64) -> Self;
}

impl ClampProbabilityVar for f64 {
    #[inline(always)]
    fn to_double(self) -> f64 {
        self
    }
    #[inline(always)]
    fn from_double(v: f64) -> Self {
        v
    }
}

impl ClampProbabilityVar for f32 {
    #[inline(always)]
    fn to_double(self) -> f64 {
        self as f64
    }
    #[inline(always)]
    fn from_double(v: f64) -> Self {
        v as f32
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
