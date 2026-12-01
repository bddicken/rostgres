//! Twins of the macros in src/include/nodes/memnodes.h.

use crate::*;

/// MemoryContextIsValid
///      True iff memory context is valid.
///
/// Add new context types to the set accepted by this macro.
///
/// ```c
/// #define MemoryContextIsValid(context) \
///     ((context) != NULL && \
///      (IsA((context), AllocSetContext) || \
///       IsA((context), SlabContext) || \
///       IsA((context), GenerationContext) || \
///       IsA((context), BumpContext)))
/// ```
#[inline(always)]
pub unsafe fn MemoryContextIsValid(context: MemoryContext) -> bool {
    !context.is_null()
        && (IsA(context, T_AllocSetContext)
            || IsA(context, T_SlabContext)
            || IsA(context, T_GenerationContext)
            || IsA(context, T_BumpContext))
}
