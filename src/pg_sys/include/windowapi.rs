//! Twins of the macros in src/include/windowapi.h.

use crate::*;

/// `#define PG_WINDOW_OBJECT() ((WindowObject) fcinfo->context)`
///
/// As for the fmgr.h macros, the implicit `fcinfo` is taken explicitly.
#[inline(always)]
pub unsafe fn PG_WINDOW_OBJECT(fcinfo: FunctionCallInfo) -> WindowObject {
    (*fcinfo).context as WindowObject
}
