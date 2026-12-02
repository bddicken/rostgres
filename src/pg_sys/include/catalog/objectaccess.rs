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

/// ```c
/// #define InvokeObjectPostAlterHookArgStr(classId,objectName,subId,     \
///                                      auxiliaryId,is_internal)       \
///     do {                                                            \
///         if (object_access_hook_str)                                     \
///             RunObjectPostAlterHookStr((classId),(objectName),(subId),   \
///                                    (auxiliaryId),(is_internal));    \
///     } while(0)
/// ```
///
/// The C passes `subId` as written, an `int` or an enum, to the `int`
/// parameter of RunObjectPostAlterHookStr; the caller converts.  As for
/// InvokeFunctionExecuteHook, the hook variable is read by value.
#[inline(always)]
pub unsafe fn InvokeObjectPostAlterHookArgStr(
    classId: Oid,
    objectName: *const core::ffi::c_char,
    subId: core::ffi::c_int,
    auxiliaryId: Oid,
    is_internal: bool,
) {
    if (&raw const object_access_hook_str).read().is_some() {
        RunObjectPostAlterHookStr(classId, objectName, subId, auxiliaryId, is_internal);
    }
}
