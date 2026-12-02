//! Twins of the macros in src/include/windowapi.h.

use crate::*;

/// `#define PG_WINDOW_OBJECT() ((WindowObject) fcinfo->context)`
///
/// As for the fmgr.h macros, the implicit `fcinfo` is taken explicitly.
#[inline(always)]
pub unsafe fn PG_WINDOW_OBJECT(fcinfo: FunctionCallInfo) -> WindowObject {
    (*fcinfo).context as WindowObject
}

/// ```c
/// #define WindowObjectIsValid(winobj) \
///     ((winobj) != NULL && IsA(winobj, WindowObjectData))
/// ```
///
/// Generic over the pointee: nodeWindowAgg.rs defines the struct that the
/// header leaves opaque, and passes its own pointer type.
#[inline(always)]
pub unsafe fn WindowObjectIsValid<T>(winobj: *const T) -> bool {
    !winobj.is_null() && IsA(winobj, T_WindowObjectData)
}
