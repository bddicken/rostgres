//! Twins of the macros in src/include/catalog/objectaccess.h.

use crate::*;

/// ```c
/// #define InvokeObjectPostCreateHook(classId,objectId,subId)          \
///     InvokeObjectPostCreateHookArg((classId),(objectId),(subId),false)
/// ```
///
/// The C passes `subId` as written to the `int` parameter of
/// RunObjectPostCreateHook; the caller converts.
#[inline(always)]
pub unsafe fn InvokeObjectPostCreateHook(classId: Oid, objectId: Oid, subId: core::ffi::c_int) {
    InvokeObjectPostCreateHookArg(classId, objectId, subId, false)
}

/// ```c
/// #define InvokeObjectPostCreateHookArg(classId,objectId,subId,is_internal) \
///     do {                                                            \
///         if (object_access_hook)                                     \
///             RunObjectPostCreateHook((classId),(objectId),(subId),   \
///                                     (is_internal));                 \
///     } while(0)
/// ```
///
/// As for InvokeFunctionExecuteHook, the hook variable is read by value.
#[inline(always)]
pub unsafe fn InvokeObjectPostCreateHookArg(
    classId: Oid,
    objectId: Oid,
    subId: core::ffi::c_int,
    is_internal: bool,
) {
    if (&raw const object_access_hook).read().is_some() {
        RunObjectPostCreateHook(classId, objectId, subId, is_internal);
    }
}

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
/// #define InvokeObjectPostAlterHook(classId,objectId,subId)           \
///     InvokeObjectPostAlterHookArg((classId),(objectId),(subId),      \
///                                  InvalidOid,false)
/// ```
///
/// The C passes `subId` as written to the `int` parameter of
/// RunObjectPostAlterHook; the caller converts.
#[inline(always)]
pub unsafe fn InvokeObjectPostAlterHook(classId: Oid, objectId: Oid, subId: core::ffi::c_int) {
    InvokeObjectPostAlterHookArg(classId, objectId, subId, InvalidOid, false)
}

/// ```c
/// #define InvokeObjectPostAlterHookArg(classId,objectId,subId,        \
///                                      auxiliaryId,is_internal)       \
///     do {                                                            \
///         if (object_access_hook)                                     \
///             RunObjectPostAlterHook((classId),(objectId),(subId),    \
///                                    (auxiliaryId),(is_internal));    \
///     } while(0)
/// ```
///
/// As for InvokeFunctionExecuteHook, the hook variable is read by value.
#[inline(always)]
pub unsafe fn InvokeObjectPostAlterHookArg(
    classId: Oid,
    objectId: Oid,
    subId: core::ffi::c_int,
    auxiliaryId: Oid,
    is_internal: bool,
) {
    if (&raw const object_access_hook).read().is_some() {
        RunObjectPostAlterHook(classId, objectId, subId, auxiliaryId, is_internal);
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
