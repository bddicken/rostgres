//! Twins of the macros in src/include/nodes/value.h.

use core::ffi::*;

use crate::*;

/// `#define intVal(v) (castNode(Integer, v)->ival)`
///
/// The twin is the macro read as a value.
#[inline(always)]
pub unsafe fn intVal<T>(v: *const T) -> c_int {
    (*castNode::<Integer, T>(T_Integer, v)).ival
}
