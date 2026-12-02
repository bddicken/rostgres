//! Twins of the macros in src/include/commands/event_trigger.h.

use crate::*;

/// EventTriggerData is the node type that is passed as fmgr "context" info
/// when a function is called by the event trigger manager.
///
/// ```c
/// #define CALLED_AS_EVENT_TRIGGER(fcinfo) \
///     ((fcinfo)->context != NULL && IsA((fcinfo)->context, EventTriggerData))
/// ```
#[inline(always)]
pub unsafe fn CALLED_AS_EVENT_TRIGGER(fcinfo: FunctionCallInfo) -> bool {
    !(*fcinfo).context.is_null() && IsA((*fcinfo).context, T_EventTriggerData)
}
