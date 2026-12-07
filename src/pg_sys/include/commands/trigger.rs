//! Twins of the macros in src/include/commands/trigger.h.
//!
//! TriggerEvent is a uint32 and the TRIGGER_EVENT_xxx constants are ints, so
//! each `(event) & TRIGGER_EVENT_xxx` is computed in uint32, and so is the
//! comparison that follows it.

use crate::*;

/// TriggerData is the node type that is passed as fmgr "context" info
/// when a function is called by the trigger manager.
///
/// ```c
/// #define CALLED_AS_TRIGGER(fcinfo) \
///     ((fcinfo)->context != NULL && IsA((fcinfo)->context, TriggerData))
/// ```
#[inline(always)]
pub unsafe fn CALLED_AS_TRIGGER(fcinfo: FunctionCallInfo) -> bool {
    !(*fcinfo).context.is_null() && IsA((*fcinfo).context, T_TriggerData)
}

/// ```c
/// #define TRIGGER_FIRED_BY_INSERT(event) \
///     (((event) & TRIGGER_EVENT_OPMASK) == TRIGGER_EVENT_INSERT)
/// ```
#[inline(always)]
pub fn TRIGGER_FIRED_BY_INSERT(event: TriggerEvent) -> bool {
    (event & TRIGGER_EVENT_OPMASK as TriggerEvent) == TRIGGER_EVENT_INSERT as TriggerEvent
}

/// ```c
/// #define TRIGGER_FIRED_BY_UPDATE(event) \
///     (((event) & TRIGGER_EVENT_OPMASK) == TRIGGER_EVENT_UPDATE)
/// ```
#[inline(always)]
pub fn TRIGGER_FIRED_BY_UPDATE(event: TriggerEvent) -> bool {
    (event & TRIGGER_EVENT_OPMASK as TriggerEvent) == TRIGGER_EVENT_UPDATE as TriggerEvent
}

/// ```c
/// #define TRIGGER_FIRED_FOR_ROW(event) \
///     ((event) & TRIGGER_EVENT_ROW)
/// ```
///
/// The result is the masked event, not a boolean: the caller writes the
/// `!= 0` or `== 0` that C leaves implicit.
#[inline(always)]
pub fn TRIGGER_FIRED_FOR_ROW(event: TriggerEvent) -> TriggerEvent {
    event & TRIGGER_EVENT_ROW as TriggerEvent
}

/// ```c
/// #define TRIGGER_FIRED_FOR_STATEMENT(event) \
///     (!TRIGGER_FIRED_FOR_ROW(event))
/// ```
///
/// The C's `!` gives an int that is 0 or 1; the twin returns it as a bool.
#[inline(always)]
pub fn TRIGGER_FIRED_FOR_STATEMENT(event: TriggerEvent) -> bool {
    TRIGGER_FIRED_FOR_ROW(event) == 0
}

/// ```c
/// #define TRIGGER_FIRED_BEFORE(event) \
///     (((event) & TRIGGER_EVENT_TIMINGMASK) == TRIGGER_EVENT_BEFORE)
/// ```
#[inline(always)]
pub fn TRIGGER_FIRED_BEFORE(event: TriggerEvent) -> bool {
    (event & TRIGGER_EVENT_TIMINGMASK as TriggerEvent) == TRIGGER_EVENT_BEFORE as TriggerEvent
}

/// ```c
/// #define TRIGGER_FIRED_BY_DELETE(event) \
///     (((event) & TRIGGER_EVENT_OPMASK) == TRIGGER_EVENT_DELETE)
/// ```
#[inline(always)]
pub fn TRIGGER_FIRED_BY_DELETE(event: TriggerEvent) -> bool {
    (event & TRIGGER_EVENT_OPMASK as TriggerEvent) == TRIGGER_EVENT_DELETE as TriggerEvent
}

/// ```c
/// #define TRIGGER_FIRED_AFTER(event) \
///     (((event) & TRIGGER_EVENT_TIMINGMASK) == TRIGGER_EVENT_AFTER)
/// ```
#[inline(always)]
pub fn TRIGGER_FIRED_AFTER(event: TriggerEvent) -> bool {
    (event & TRIGGER_EVENT_TIMINGMASK as TriggerEvent) == TRIGGER_EVENT_AFTER as TriggerEvent
}

/* added by pe1 */

/// ```c
/// #define TRIGGER_FIRED_BY_TRUNCATE(event) \
///     (((event) & TRIGGER_EVENT_OPMASK) == TRIGGER_EVENT_TRUNCATE)
/// ```
#[inline(always)]
pub fn TRIGGER_FIRED_BY_TRUNCATE(event: TriggerEvent) -> bool {
    (event & TRIGGER_EVENT_OPMASK as TriggerEvent) == TRIGGER_EVENT_TRUNCATE as TriggerEvent
}

/// ```c
/// #define TRIGGER_FIRED_INSTEAD(event) \
///     (((event) & TRIGGER_EVENT_TIMINGMASK) == TRIGGER_EVENT_INSTEAD)
/// ```
#[inline(always)]
pub fn TRIGGER_FIRED_INSTEAD(event: TriggerEvent) -> bool {
    (event & TRIGGER_EVENT_TIMINGMASK as TriggerEvent) == TRIGGER_EVENT_INSTEAD as TriggerEvent
}
