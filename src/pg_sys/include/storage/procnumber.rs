//! Twins of the macros in src/include/storage/procnumber.h.

use core::ffi::*;

use crate::*;

/// `#define MAX_BACKENDS ((1U << MAX_BACKENDS_BITS)-1)`
///
/// An unsigned int: `1U` makes the shift and the subtraction unsigned.
pub const MAX_BACKENDS: c_uint = (1u32 << MAX_BACKENDS_BITS) - 1;
