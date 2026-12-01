//! Twins of the macros in src/include/utils/palloc.h.

use core::mem::size_of;

use crate::{CurrentMemoryContext, MemoryContext, palloc, palloc0};

/// `#define palloc_object(type) ((type *) palloc(sizeof(type)))`
///
/// Allocate space for one object of type "type"
#[inline(always)]
pub unsafe fn palloc_object<T>() -> *mut T {
    palloc(size_of::<T>()).cast()
}

/// `#define palloc0_object(type) ((type *) palloc0(sizeof(type)))`
#[inline(always)]
pub unsafe fn palloc0_object<T>() -> *mut T {
    palloc0(size_of::<T>()).cast()
}

/// ```c
/// static inline MemoryContext
/// MemoryContextSwitchTo(MemoryContext context)
/// ```
#[inline(always)]
pub unsafe fn MemoryContextSwitchTo(context: MemoryContext) -> MemoryContext {
    let old: MemoryContext = CurrentMemoryContext;

    CurrentMemoryContext = context;
    old
}
