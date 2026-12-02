//! Twins of the macros in src/include/utils/palloc.h.

use core::ffi::*;
use core::mem::size_of;

use crate::*;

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

/// `#define palloc_array(type, count) ((type *) palloc_mul(sizeof(type), count))`
///
/// Allocate space for "count" objects of type "type"
///
/// `count` is converted to Size by the call to palloc_mul(); the caller
/// writes that conversion.
#[inline(always)]
pub unsafe fn palloc_array<T>(count: Size) -> *mut T {
    palloc_mul(size_of::<T>(), count).cast()
}

/// `#define palloc0_array(type, count) ((type *) palloc0_mul(sizeof(type), count))`
#[inline(always)]
pub unsafe fn palloc0_array<T>(count: Size) -> *mut T {
    palloc0_mul(size_of::<T>(), count).cast()
}

/// `#define palloc_array_extended(type, count, flags) ((type *) palloc_mul_extended(sizeof(type), count, flags))`
///
/// `count` is converted to Size by the call to palloc_mul_extended(); the
/// caller writes that conversion.
#[inline(always)]
pub unsafe fn palloc_array_extended<T>(count: Size, flags: c_int) -> *mut T {
    palloc_mul_extended(size_of::<T>(), count, flags).cast()
}

/// `#define repalloc_array(pointer, type, count) ((type *) repalloc_mul(pointer, sizeof(type), count))`
///
/// `count` is converted to Size by the call to repalloc_mul(); the caller
/// writes that conversion.
#[inline(always)]
pub unsafe fn repalloc_array<T>(pointer: *mut T, count: Size) -> *mut T {
    repalloc_mul(pointer.cast(), size_of::<T>(), count).cast()
}

/// `#define repalloc_array_extended(pointer, type, count, flags) ((type *) repalloc_mul_extended(pointer, sizeof(type), count, flags))`
///
/// `count` is converted to Size by the call to repalloc_mul_extended(); the
/// caller writes that conversion.
#[inline(always)]
pub unsafe fn repalloc_array_extended<T>(pointer: *mut T, count: Size, flags: c_int) -> *mut T {
    repalloc_mul_extended(pointer.cast(), size_of::<T>(), count, flags).cast()
}

/// `#define repalloc0_array(pointer, type, oldcount, count) ((type *) repalloc0(pointer, mul_size(sizeof(type), oldcount), mul_size(sizeof(type), count)))`
///
/// `oldcount` and `count` are converted to Size by the calls to mul_size();
/// the caller writes those conversions.
#[inline(always)]
pub unsafe fn repalloc0_array<T>(pointer: *mut T, oldcount: Size, count: Size) -> *mut T {
    repalloc0(
        pointer.cast(),
        mul_size(size_of::<T>(), oldcount),
        mul_size(size_of::<T>(), count),
    )
    .cast()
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

/// `extern char *psprintf(const char *fmt, ...) pg_attribute_printf(1, 2);`
///
/// sprintf into a palloc'd buffer.  The function is in psprintf.c; this is
/// its call with the arguments checked against the format at compile time,
/// which is what pg_attribute_printf gives the C (see printf.rs).
#[macro_export]
macro_rules! psprintf {
    ($($args:tt)+) => {
        $crate::__pg_printf!(($crate::psprintf) () $($args)+)
    };
}
