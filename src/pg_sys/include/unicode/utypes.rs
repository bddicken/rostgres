//! Twins of the macros in ICU's unicode/utypes.h, the C branch (the
//! header has static inline functions instead for C++).  Their bodies are
//! the same in every ICU version.

use crate::*;

/// `#define U_SUCCESS(x) ((x)<=U_ZERO_ERROR)`
///
/// Does the error code indicate success?
#[inline(always)]
pub fn U_SUCCESS(x: UErrorCode) -> bool {
    x <= U_ZERO_ERROR
}

/// `#define U_FAILURE(x) ((x)>U_ZERO_ERROR)`
///
/// Does the error code indicate a failure?
#[inline(always)]
pub fn U_FAILURE(x: UErrorCode) -> bool {
    x > U_ZERO_ERROR
}
