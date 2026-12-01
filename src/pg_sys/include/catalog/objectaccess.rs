//! Twins of the macros in src/include/catalog/objectaccess.h.

use crate::*;

/// ```c
/// #define InvokeFunctionExecuteHook(objectId)     \
///     do {                                        \
///         if (object_access_hook)                 \
///             RunFunctionExecuteHook(objectId);   \
///     } while(0)
/// ```
///
/// The hook variable is read by value through a raw pointer, which is what
/// the C's test of it does; a reference to a `static mut` is not allowed.
#[inline(always)]
pub unsafe fn InvokeFunctionExecuteHook(objectId: Oid) {
    if (&raw const object_access_hook).read().is_some() {
        RunFunctionExecuteHook(objectId);
    }
}
