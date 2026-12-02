//! Twins of the macros in src/include/utils/memutils.h.

use core::ffi::CStr;

use crate::libc::SIZE_MAX;
use crate::{AllocSetContextCreateInternal, MemoryContext, Size};

/// `#define MaxAllocSize ((Size) 0x3fffffff)` /* 1 gigabyte - 1 */
pub const MaxAllocSize: Size = 0x3fffffff;

/// `#define MaxAllocHugeSize (SIZE_MAX / 2)`
///
/// SIZE_MAX is a size_t.  Bindgen cannot evaluate it and gives 0.
pub const MaxAllocHugeSize: Size = SIZE_MAX / 2;

/// `#define AllocSizeIsValid(size) ((Size) (size) <= MaxAllocSize)`
///
/// The caller writes the conversion to Size.
#[inline(always)]
pub fn AllocSizeIsValid(size: Size) -> bool {
    size <= MaxAllocSize
}

/// `#define InvalidAllocSize SIZE_MAX`
///
/// SIZE_MAX is a size_t.  Bindgen gives -1.
pub const InvalidAllocSize: Size = SIZE_MAX;

/// `#define AllocHugeSizeIsValid(size) ((Size) (size) <= MaxAllocHugeSize)`
///
/// The caller writes the conversion to Size.
#[inline(always)]
pub fn AllocHugeSizeIsValid(size: Size) -> bool {
    size <= MaxAllocHugeSize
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

/// ```c
/// #define MemoryContextCopyAndSetIdentifier(cxt, id) \
///     MemoryContextSetIdentifier(cxt, MemoryContextStrdup(cxt, id))
/// ```
#[inline(always)]
pub unsafe fn MemoryContextCopyAndSetIdentifier(cxt: MemoryContext, id: *const core::ffi::c_char) {
    crate::MemoryContextSetIdentifier(cxt, crate::MemoryContextStrdup(cxt, id))
}

/// pg_memory_is_all_zeros
///
/// Test if a memory region starting at "ptr" and of size "len" is full of
/// zeroes.
///
/// The test is divided into multiple cases for safety reason and multiple
/// phases for efficiency.
///
/// Case 1: len < sizeof(size_t) bytes, then byte-by-byte comparison.
/// Case 2: len < (sizeof(size_t) * 8 - 1) bytes:
///       - Phase 1: byte-by-byte comparison, until the pointer is aligned.
///       - Phase 2: size_t comparisons, with aligned pointers, up to the last
///                  location possible.
///       - Phase 3: byte-by-byte comparison, until the end location.
/// Case 3: len >= (sizeof(size_t) * 8) bytes, same as case 2 except that an
///         additional phase is placed between Phase 1 and Phase 2, with
///         (8 * sizeof(size_t)) comparisons using bitwise OR to encourage
///         compilers to use SIMD instructions if available, up to the last
///         aligned location possible.
///
/// Case 1 and Case 2 are mandatory to ensure that we won't read beyond the
/// memory area.  This is portable for 32-bit and 64-bit architectures.
///
/// Caller must ensure that "ptr" is not NULL.
///
/// Generic where the C takes `const void *`.  The end pointers are computed
/// with wrapping_add and wrapping_sub: `aligned_end - (sizeof(size_t) * 7)`
/// may point before the start of the area when the loop does not run, and
/// the C computes the same address.
#[inline]
pub unsafe fn pg_memory_is_all_zeros<T>(ptr: *const T, len: usize) -> bool {
    const SZ: usize = core::mem::size_of::<usize>();
    let mut p: *const u8 = ptr as *const u8;
    let end: *const u8 = p.wrapping_add(len);
    let aligned_end: *const u8 = ((end as usize) & !(SZ - 1)) as *const u8;

    if len < SZ {
        while p < end {
            let c = *p;
            p = p.add(1);
            if c != 0 {
                return false;
            }
        }
        return true;
    }

    /* "len" in the [sizeof(size_t), sizeof(size_t) * 8 - 1] range */
    if len < SZ * 8 {
        /* Compare bytes until the pointer "p" is aligned */
        while ((p as usize) & (SZ - 1)) != 0 {
            if p == end {
                return true;
            }
            let c = *p;
            p = p.add(1);
            if c != 0 {
                return false;
            }
        }

        /*
         * Compare remaining size_t-aligned chunks.
         *
         * There is no risk to read beyond the memory area, as "aligned_end"
         * cannot be higher than "end".
         */
        while p < aligned_end {
            if *(p as *const usize) != 0 {
                return false;
            }
            p = p.add(SZ);
        }

        /* Compare remaining bytes until the end */
        while p < end {
            let c = *p;
            p = p.add(1);
            if c != 0 {
                return false;
            }
        }
        return true;
    }

    /* "len" in the [sizeof(size_t) * 8, inf) range */

    /* Compare bytes until the pointer "p" is aligned */
    while ((p as usize) & (SZ - 1)) != 0 {
        if p == end {
            return true;
        }

        let c = *p;
        p = p.add(1);
        if c != 0 {
            return false;
        }
    }

    /*
     * Compare 8 * sizeof(size_t) chunks at once.
     *
     * For performance reasons, we manually unroll this loop and purposefully
     * use bitwise-ORs to combine each comparison.  This prevents boolean
     * short-circuiting and lets the compiler know that it's safe to access
     * all 8 elements regardless of the result of the other comparisons.  This
     * seems to be enough to coax a few compilers into using SIMD
     * instructions.
     */
    while p < aligned_end.wrapping_sub(SZ * 7) {
        let w = p as *const usize;
        if (*w.add(0) != 0)
            | (*w.add(1) != 0)
            | (*w.add(2) != 0)
            | (*w.add(3) != 0)
            | (*w.add(4) != 0)
            | (*w.add(5) != 0)
            | (*w.add(6) != 0)
            | (*w.add(7) != 0)
        {
            return false;
        }
        p = p.add(SZ * 8);
    }

    /*
     * Compare remaining size_t-aligned chunks.
     *
     * There is no risk to read beyond the memory area, as "aligned_end"
     * cannot be higher than "end".
     */
    while p < aligned_end {
        if *(p as *const usize) != 0 {
            return false;
        }
        p = p.add(SZ);
    }

    /* Compare remaining bytes until the end */
    while p < end {
        let c = *p;
        p = p.add(1);
        if c != 0 {
            return false;
        }
    }

    true
}
