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

/// `#define strVal(v) (castNode(String, v)->sval)`
///
/// The twin is the macro read as a value.
#[inline(always)]
pub unsafe fn strVal<T>(v: *const T) -> *mut c_char {
    (*castNode::<crate::String, T>(T_String, v)).sval
}

/// `#define floatVal(v) atof(castNode(Float, v)->fval)`
#[inline(always)]
pub unsafe fn floatVal<T>(v: *const T) -> c_double {
    crate::libc::atof((*castNode::<Float, T>(T_Float, v)).fval)
}

/// `#define boolVal(v) (castNode(Boolean, v)->boolval)`
///
/// The twin is the macro read as a value.
#[inline(always)]
pub unsafe fn boolVal<T>(v: *const T) -> bool {
    (*castNode::<Boolean, T>(T_Boolean, v)).boolval
}
