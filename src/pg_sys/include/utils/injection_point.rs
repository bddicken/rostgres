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

/// ```c
/// #ifdef USE_INJECTION_POINTS
/// #define INJECTION_POINT_CACHED(name, arg) InjectionPointCached(name, arg)
/// #else
/// #define INJECTION_POINT_CACHED(name, arg) ((void) name)
/// #endif
/// ```
///
/// As for INJECTION_POINT: without USE_INJECTION_POINTS the twin evaluates
/// `arg`, which the C macro does not; callers pass a constant.
#[cfg(USE_INJECTION_POINTS)]
#[inline(always)]
pub unsafe fn INJECTION_POINT_CACHED(name: *const c_char, arg: *mut c_void) {
    InjectionPointCached(name, arg)
}

#[cfg(not(USE_INJECTION_POINTS))]
#[inline(always)]
pub unsafe fn INJECTION_POINT_CACHED(name: *const c_char, arg: *mut c_void) {
    let _ = name;
    let _ = arg;
}

/// ```c
/// #ifdef USE_INJECTION_POINTS
/// #define IS_INJECTION_POINT_ATTACHED(name) IsInjectionPointAttached(name)
/// #else
/// #define IS_INJECTION_POINT_ATTACHED(name) (false)
/// #endif
/// ```
#[cfg(USE_INJECTION_POINTS)]
#[inline(always)]
pub unsafe fn IS_INJECTION_POINT_ATTACHED(name: *const c_char) -> bool {
    IsInjectionPointAttached(name)
}

#[cfg(not(USE_INJECTION_POINTS))]
#[inline(always)]
pub unsafe fn IS_INJECTION_POINT_ATTACHED(name: *const c_char) -> bool {
    let _ = name;
    false
}

/* added by e47 */

/// ```c
/// #ifdef USE_INJECTION_POINTS
/// #define INJECTION_POINT_LOAD(name) InjectionPointLoad(name)
/// #else
/// #define INJECTION_POINT_LOAD(name) ((void) name)
/// #endif
/// ```
#[cfg(USE_INJECTION_POINTS)]
#[inline(always)]
pub unsafe fn INJECTION_POINT_LOAD(name: *const c_char) {
    InjectionPointLoad(name)
}

#[cfg(not(USE_INJECTION_POINTS))]
#[inline(always)]
pub unsafe fn INJECTION_POINT_LOAD(name: *const c_char) {
    let _ = name;
}
