//! Twins of the macros in src/include/catalog/pg_trigger.h.
//!
//! tgtype is an int16, promoted to int where the macros apply `&` to it and
//! a TRIGGER_TYPE_xxx constant (an int); the caller writes that promotion,
//! `tgtype as c_int`.  The macros that mask return the masked int, as the C
//! does; the ones that compare return bool.

use core::ffi::*;

use crate::*;

/// `#define TRIGGER_FOR_ROW(type) ((type) & TRIGGER_TYPE_ROW)`
#[inline(always)]
pub fn TRIGGER_FOR_ROW(type_: c_int) -> c_int {
    type_ & TRIGGER_TYPE_ROW
}

/// ```c
/// #define TRIGGER_FOR_BEFORE(type) \
///     (((type) & TRIGGER_TYPE_TIMING_MASK) == TRIGGER_TYPE_BEFORE)
/// ```
#[inline(always)]
pub fn TRIGGER_FOR_BEFORE(type_: c_int) -> bool {
    (type_ & TRIGGER_TYPE_TIMING_MASK) == TRIGGER_TYPE_BEFORE
}

/// ```c
/// #define TRIGGER_FOR_AFTER(type) \
///     (((type) & TRIGGER_TYPE_TIMING_MASK) == TRIGGER_TYPE_AFTER)
/// ```
#[inline(always)]
pub fn TRIGGER_FOR_AFTER(type_: c_int) -> bool {
    (type_ & TRIGGER_TYPE_TIMING_MASK) == TRIGGER_TYPE_AFTER
}

/// ```c
/// #define TRIGGER_FOR_INSTEAD(type) \
///     (((type) & TRIGGER_TYPE_TIMING_MASK) == TRIGGER_TYPE_INSTEAD)
/// ```
#[inline(always)]
pub fn TRIGGER_FOR_INSTEAD(type_: c_int) -> bool {
    (type_ & TRIGGER_TYPE_TIMING_MASK) == TRIGGER_TYPE_INSTEAD
}

/// `#define TRIGGER_FOR_INSERT(type) ((type) & TRIGGER_TYPE_INSERT)`
#[inline(always)]
pub fn TRIGGER_FOR_INSERT(type_: c_int) -> c_int {
    type_ & TRIGGER_TYPE_INSERT
}

/// `#define TRIGGER_FOR_DELETE(type) ((type) & TRIGGER_TYPE_DELETE)`
#[inline(always)]
pub fn TRIGGER_FOR_DELETE(type_: c_int) -> c_int {
    type_ & TRIGGER_TYPE_DELETE
}

/// `#define TRIGGER_FOR_UPDATE(type) ((type) & TRIGGER_TYPE_UPDATE)`
#[inline(always)]
pub fn TRIGGER_FOR_UPDATE(type_: c_int) -> c_int {
    type_ & TRIGGER_TYPE_UPDATE
}

/// `#define TRIGGER_FOR_TRUNCATE(type) ((type) & TRIGGER_TYPE_TRUNCATE)`
#[inline(always)]
pub fn TRIGGER_FOR_TRUNCATE(type_: c_int) -> c_int {
    type_ & TRIGGER_TYPE_TRUNCATE
}

/// Macros for manipulating tgtype
///
/// `#define TRIGGER_CLEAR_TYPE(type) ((type) = 0)`
///
/// The macro assigns to its argument, so the twin takes a pointer to it.
/// Only `int16` variables (tgtype) are passed to it.
#[inline(always)]
pub unsafe fn TRIGGER_CLEAR_TYPE(type_: *mut int16) {
    *type_ = 0;
}

/// `#define TRIGGER_SETT_ROW(type) ((type) |= TRIGGER_TYPE_ROW)`
///
/// The macro assigns to its argument, so the twin takes a pointer to it.
/// Only `int16` variables (tgtype) are passed to it: the `|=` is computed in
/// int and converted back to int16, as the C's compound assignment does.
#[inline(always)]
pub unsafe fn TRIGGER_SETT_ROW(type_: *mut int16) {
    *type_ = (*type_ as c_int | TRIGGER_TYPE_ROW) as int16;
}

/// Efficient macro for checking if tgtype matches a particular level
/// (TRIGGER_TYPE_ROW or TRIGGER_TYPE_STATEMENT), timing (TRIGGER_TYPE_BEFORE,
/// TRIGGER_TYPE_AFTER or TRIGGER_TYPE_INSTEAD), and event (TRIGGER_TYPE_INSERT,
/// TRIGGER_TYPE_DELETE, TRIGGER_TYPE_UPDATE, or TRIGGER_TYPE_TRUNCATE).  Note
/// that a tgtype can match more than one event, but only one level or timing.
///
/// ```c
/// #define TRIGGER_TYPE_MATCHES(type, level, timing, event) \
///     (((type) & (TRIGGER_TYPE_LEVEL_MASK | TRIGGER_TYPE_TIMING_MASK | (event))) == ((level) | (timing) | (event)))
/// ```
#[inline(always)]
pub fn TRIGGER_TYPE_MATCHES(type_: c_int, level: c_int, timing: c_int, event: c_int) -> bool {
    (type_ & (TRIGGER_TYPE_LEVEL_MASK | TRIGGER_TYPE_TIMING_MASK | event))
        == (level | timing | event)
}

/// Macro to determine whether tgnewtable or tgoldtable has been specified for
/// a trigger.
///
/// ```c
/// #define TRIGGER_USES_TRANSITION_TABLE(namepointer) \
///     ((namepointer) != (char *) NULL)
/// ```
#[inline(always)]
pub fn TRIGGER_USES_TRANSITION_TABLE(namepointer: *const c_char) -> bool {
    !namepointer.is_null()
}
