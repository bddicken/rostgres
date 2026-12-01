//! Twins of the macros in src/include/access/multixact.h.

use crate::*;

/// `#define FirstMultiXactId ((MultiXactId) 1)`
pub const FirstMultiXactId: MultiXactId = 1;
