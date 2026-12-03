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
/// #define InvokeObjectDropHook(classId,objectId,subId)                \
///     InvokeObjectDropHookArg((classId),(objectId),(subId),0)
/// ```
///
/// The C passes `subId` as written to the `int` parameter of
/// RunObjectDropHook; the caller converts.
#[inline(always)]
pub unsafe fn InvokeObjectDropHook(classId: Oid, objectId: Oid, subId: core::ffi::c_int) {
    InvokeObjectDropHookArg(classId, objectId, subId, 0)
}

/// ```c
/// #define InvokeObjectDropHookArg(classId,objectId,subId,dropflags)   \
///     do {                                                            \
///         if (object_access_hook)                                     \
///             RunObjectDropHook((classId),(objectId),(subId),         \
///                               (dropflags));                         \
///     } while(0)
/// ```
///
/// The C passes `subId` and `dropflags` as written to the `int` parameters
/// of RunObjectDropHook; the caller converts.  As for
/// InvokeFunctionExecuteHook, the hook variable is read by value.
#[inline(always)]
pub unsafe fn InvokeObjectDropHookArg(
    classId: Oid,
    objectId: Oid,
    subId: core::ffi::c_int,
    dropflags: core::ffi::c_int,
) {
    if (&raw const object_access_hook).read().is_some() {
        RunObjectDropHook(classId, objectId, subId, dropflags);
    }
}

/// ```c
/// #define InvokeObjectTruncateHook(objectId)                          \
///     do {                                                            \
///         if (object_access_hook)                                     \
///             RunObjectTruncateHook(objectId);                        \
///     } while(0)
/// ```
///
/// As for InvokeFunctionExecuteHook, the hook variable is read by value.
#[inline(always)]
pub unsafe fn InvokeObjectTruncateHook(objectId: Oid) {
    if (&raw const object_access_hook).read().is_some() {
        RunObjectTruncateHook(objectId);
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

/// ```c
/// #define InvokeNamespaceSearchHook(objectId, ereport_on_violation)  \
///     (!object_access_hook                                            \
///      ? true                                                         \
///      : RunNamespaceSearchHook((objectId), (ereport_on_violation)))
/// ```
///
/// As for InvokeFunctionExecuteHook, the hook variable is read by value.
#[inline(always)]
pub unsafe fn InvokeNamespaceSearchHook(objectId: Oid, ereport_on_violation: bool) -> bool {
    if (&raw const object_access_hook).read().is_none() {
        true
    } else {
        RunNamespaceSearchHook(objectId, ereport_on_violation)
    }
}
