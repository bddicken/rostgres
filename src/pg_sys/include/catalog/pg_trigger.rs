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
