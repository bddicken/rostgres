//! Twins of the macros in src/include/utils/injection_point.h.

use core::ffi::*;

#[allow(unused_imports)]
use crate::*;

/// Injection points require --enable-injection-points.
///
/// ```c
/// #ifdef USE_INJECTION_POINTS
/// #define INJECTION_POINT(name, arg) InjectionPointRun(name, arg)
/// #else
/// #define INJECTION_POINT(name, arg) ((void) name)
/// #endif
/// ```
///
/// Without USE_INJECTION_POINTS the C macro does not evaluate `arg`; the twin,
/// a function, does.  Callers pass a constant (NULL in every caller ported so
/// far), for which that makes no difference.
#[cfg(USE_INJECTION_POINTS)]
#[inline(always)]
pub unsafe fn INJECTION_POINT(name: *const c_char, arg: *mut c_void) {
    InjectionPointRun(name, arg)
}

#[cfg(not(USE_INJECTION_POINTS))]
#[inline(always)]
pub unsafe fn INJECTION_POINT(name: *const c_char, arg: *mut c_void) {
    let _ = name;
    let _ = arg;
}
