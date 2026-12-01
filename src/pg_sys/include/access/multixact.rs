//! Twins of the macros in src/include/access/multixact.h.

use crate::*;

/// `#define InvalidMultiXactId ((MultiXactId) 0)`
pub const InvalidMultiXactId: MultiXactId = 0;

/// `#define FirstMultiXactId ((MultiXactId) 1)`
pub const FirstMultiXactId: MultiXactId = 1;

/// `#define MultiXactIdIsValid(multi) ((multi) != InvalidMultiXactId)`
///
/// The C macro compares any integer with the MultiXactId constant; the twin
/// takes a MultiXactId (uint32), the type of every caller's argument.
#[inline(always)]
pub fn MultiXactIdIsValid(multi: MultiXactId) -> bool {
    multi != InvalidMultiXactId
}
