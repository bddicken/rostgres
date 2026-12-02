//! Twins of the macros and inline functions in
//! src/include/utils/memutils_internal.h.
//!
//! The method prototypes of every context type, MemoryContextCreate(),
//! MemoryContextAllocationFailure(), MemoryContextSizeFailure() and the
//! MemoryContextMethodID enum (a `c_uint` type alias with one constant per
//! enumerator) come from the bindings.  MEMORY_CONTEXT_METHODID_BITS is a
//! plain int there, which is its C type.  The *Check() prototypes exist in
//! the bindings only in a build with MEMORY_CONTEXT_CHECKING, as in the
//! header.

use core::ffi::*;
use core::mem::size_of;

use crate::*;

/// How many extra bytes do we need to request in order to ensure that we can
/// align a pointer to 'alignto'.  Since palloc'd pointers are already aligned
/// to MAXIMUM_ALIGNOF we can subtract that amount.  We also need to make sure
/// there is enough space for the redirection MemoryChunk.
///
/// ```c
/// #define PallocAlignedExtraBytes(alignto) \
///     ((alignto) + (sizeof(MemoryChunk) - MAXIMUM_ALIGNOF))
/// ```
///
/// Every caller passes a Size, so the expression is a Size (a size_t minus
/// the int MAXIMUM_ALIGNOF is a size_t).  The addition wraps, as size_t
/// arithmetic does.
#[inline(always)]
pub fn PallocAlignedExtraBytes(alignto: Size) -> Size {
    alignto.wrapping_add(size_of::<MemoryChunk>() - MAXIMUM_ALIGNOF as usize)
}

/// The number of bits that 8-byte memory chunk headers can use to encode the
/// MemoryContextMethodID.
///
/// ```c
/// #define MEMORY_CONTEXT_METHODID_MASK \
///     ((((uint64) 1) << MEMORY_CONTEXT_METHODID_BITS) - 1)
/// ```
pub const MEMORY_CONTEXT_METHODID_MASK: uint64 =
    ((1 as uint64) << MEMORY_CONTEXT_METHODID_BITS) - 1;

/// ```c
/// static inline void
/// MemoryContextCheckSize(MemoryContext context, Size size, int flags)
/// {
///     if (unlikely(!AllocSizeIsValid(size)))
///     {
///         if (!(flags & MCXT_ALLOC_HUGE) || !AllocHugeSizeIsValid(size))
///             MemoryContextSizeFailure(context, size, flags);
///     }
/// }
/// ```
///
/// MemoryContextSizeFailure() is pg_noreturn in the header; the bindings
/// declare it returning `()`, which changes nothing here, since nothing
/// follows the call.
#[inline(always)]
pub unsafe fn MemoryContextCheckSize(context: MemoryContext, size: Size, flags: c_int) {
    if unlikely(!AllocSizeIsValid(size)) {
        if (flags & MCXT_ALLOC_HUGE as c_int) == 0 || !AllocHugeSizeIsValid(size) {
            MemoryContextSizeFailure(context, size, flags);
        }
    }
}
