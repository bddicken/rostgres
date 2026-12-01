//! Twins of the macros in src/include/utils/memutils.h.

use core::ffi::CStr;

use crate::{AllocSetContextCreateInternal, MemoryContext, Size};

/// `#define MaxAllocSize ((Size) 0x3fffffff)` /* 1 gigabyte - 1 */
pub const MaxAllocSize: Size = 0x3fffffff;

/// `#define AllocSizeIsValid(size) ((Size) (size) <= MaxAllocSize)`
///
/// The caller writes the conversion to Size.
#[inline(always)]
pub fn AllocSizeIsValid(size: Size) -> bool {
    size <= MaxAllocSize
}

/// ```c
/// #define AllocSetContextCreate(parent, name, ...) \
///     (StaticAssertExpr(__builtin_constant_p(name), \
///                       "memory context names must be constant strings"), \
///      AllocSetContextCreateInternal(parent, name, __VA_ARGS__))
/// ```
///
/// This wrapper macro exists to check for non-constant strings used as context
/// names; that's no longer supported.  (Use MemoryContextSetIdentifier if you
/// want to provide a variable identifier.)
///
/// The C's compile-time check is carried, approximately, by the type of
/// `name`: a `c"..."` literal is a `&'static CStr` and is passed as it stands,
/// while a string built at run time is a `*const c_char` and is refused.
/// (`CStr::from_ptr()` would get one past the compiler.  Do not.)
///
/// The variable arguments are always the three sizes that
/// AllocSetContextCreateInternal() takes.  C callers pass them with one of the
/// ALLOCSET_*_SIZES macros, each of which expands to three comma-separated
/// `int` constants; Rust has no equivalent of a macro that expands to several
/// arguments, so a port writes the three constants out, each with the
/// conversion to `Size` that the C prototype applies:
///
/// ```ignore
/// AllocSetContextCreate(
///     CurrentMemoryContext,
///     c"Knapsack",
///     /* ALLOCSET_SMALL_SIZES */
///     ALLOCSET_SMALL_MINSIZE as Size,
///     ALLOCSET_SMALL_INITSIZE as Size,
///     ALLOCSET_SMALL_MAXSIZE as Size,
/// )
/// ```
///
/// The ALLOCSET_*SIZE constants themselves are plain `int` in C (no cast, no
/// suffix), which is what bindgen emits for them, so they have no twins.  The
/// ALLOCSET_*_SIZES macros are in `BLOCKLIST` in build.rs and have no twins
/// either: bindgen would otherwise emit each as a single `i32` holding its
/// last element.
#[inline(always)]
pub unsafe fn AllocSetContextCreate(
    parent: MemoryContext,
    name: &'static CStr,
    minContextSize: Size,
    initBlockSize: Size,
    maxBlockSize: Size,
) -> MemoryContext {
    AllocSetContextCreateInternal(
        parent,
        name.as_ptr(),
        minContextSize,
        initBlockSize,
        maxBlockSize,
    )
}
