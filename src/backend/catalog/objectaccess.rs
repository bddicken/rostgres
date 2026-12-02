/* -------------------------------------------------------------------------
 *
 * objectaccess.rs
 *		functions for object_access_hook on various events
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * Ported from objectaccess.c.
 *
 * -------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(RunObjectPostCreateHook(_, _, _, _));
pg_check_decl!(RunObjectDropHook(_, _, _, _));
pg_check_decl!(RunObjectTruncateHook(_));
pg_check_decl!(RunObjectPostAlterHook(_, _, _, _, _));
pg_check_decl!(RunNamespaceSearchHook(_, _));
pg_check_decl!(RunFunctionExecuteHook(_));
pg_check_decl!(RunObjectPostCreateHookStr(_, _, _, _));
pg_check_decl!(RunObjectDropHookStr(_, _, _, _));
pg_check_decl!(RunObjectTruncateHookStr(_));
pg_check_decl!(RunObjectPostAlterHookStr(_, _, _, _, _));
pg_check_decl!(RunNamespaceSearchHookStr(_, _));
pg_check_decl!(RunFunctionExecuteHookStr(_));

/*
 * Hook on object accesses.  This is intended as infrastructure for security
 * and logging plugins.
 */
#[unsafe(no_mangle)]
pub static mut object_access_hook: object_access_hook_type = None;
#[unsafe(no_mangle)]
pub static mut object_access_hook_str: object_access_hook_type_str = None;

/* the hook variables have the types catalog/objectaccess.h declares for them */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut object_access_hook_type; 2] = [
            &raw mut pg_sys::object_access_hook,
            &raw mut object_access_hook,
        ];
        let _: [*mut object_access_hook_type_str; 2] = [
            &raw mut pg_sys::object_access_hook_str,
            &raw mut object_access_hook_str,
        ];
    }
};

/*
 * RunObjectPostCreateHook
 *
 * OAT_POST_CREATE object ID based event hook entrypoint
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RunObjectPostCreateHook(
    classId: Oid,
    objectId: Oid,
    subId: c_int,
    is_internal: bool,
) {
    /* uninitialized in the C */
    let mut pc_arg: ObjectAccessPostCreate = core::mem::zeroed();

    /* caller should check, but just in case... */
    Assert!((&raw const object_access_hook).read().is_some());

    memset(
        (&raw mut pc_arg).cast::<c_void>(),
        0,
        size_of::<ObjectAccessPostCreate>(),
    );
    pc_arg.is_internal = is_internal;

    object_access_hook.unwrap_unchecked()(
        OAT_POST_CREATE,
        classId,
        objectId,
        subId,
        (&raw mut pc_arg).cast::<c_void>(),
    );
}

/*
 * RunObjectDropHook
 *
 * OAT_DROP object ID based event hook entrypoint
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RunObjectDropHook(
    classId: Oid,
    objectId: Oid,
    subId: c_int,
    dropflags: c_int,
) {
    /* uninitialized in the C */
    let mut drop_arg: ObjectAccessDrop = core::mem::zeroed();

    /* caller should check, but just in case... */
    Assert!((&raw const object_access_hook).read().is_some());

    memset(
        (&raw mut drop_arg).cast::<c_void>(),
        0,
        size_of::<ObjectAccessDrop>(),
    );
    drop_arg.dropflags = dropflags;

    object_access_hook.unwrap_unchecked()(
        OAT_DROP,
        classId,
        objectId,
        subId,
        (&raw mut drop_arg).cast::<c_void>(),
    );
}

/*
 * RunObjectTruncateHook
 *
 * OAT_TRUNCATE object ID based event hook entrypoint
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RunObjectTruncateHook(objectId: Oid) {
    /* caller should check, but just in case... */
    Assert!((&raw const object_access_hook).read().is_some());

    object_access_hook.unwrap_unchecked()(
        OAT_TRUNCATE,
        RelationRelationId as Oid,
        objectId,
        0,
        null_mut(),
    );
}

/*
 * RunObjectPostAlterHook
 *
 * OAT_POST_ALTER object ID based event hook entrypoint
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RunObjectPostAlterHook(
    classId: Oid,
    objectId: Oid,
    subId: c_int,
    auxiliaryId: Oid,
    is_internal: bool,
) {
    /* uninitialized in the C */
    let mut pa_arg: ObjectAccessPostAlter = core::mem::zeroed();

    /* caller should check, but just in case... */
    Assert!((&raw const object_access_hook).read().is_some());

    memset(
        (&raw mut pa_arg).cast::<c_void>(),
        0,
        size_of::<ObjectAccessPostAlter>(),
    );
    pa_arg.auxiliary_id = auxiliaryId;
    pa_arg.is_internal = is_internal;

    object_access_hook.unwrap_unchecked()(
        OAT_POST_ALTER,
        classId,
        objectId,
        subId,
        (&raw mut pa_arg).cast::<c_void>(),
    );
}

/*
 * RunNamespaceSearchHook
 *
 * OAT_NAMESPACE_SEARCH object ID based event hook entrypoint
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RunNamespaceSearchHook(objectId: Oid, ereport_on_violation: bool) -> bool {
    /* uninitialized in the C */
    let mut ns_arg: ObjectAccessNamespaceSearch = core::mem::zeroed();

    /* caller should check, but just in case... */
    Assert!((&raw const object_access_hook).read().is_some());

    memset(
        (&raw mut ns_arg).cast::<c_void>(),
        0,
        size_of::<ObjectAccessNamespaceSearch>(),
    );
    ns_arg.ereport_on_violation = ereport_on_violation;
    ns_arg.result = true;

    object_access_hook.unwrap_unchecked()(
        OAT_NAMESPACE_SEARCH,
        NamespaceRelationId as Oid,
        objectId,
        0,
        (&raw mut ns_arg).cast::<c_void>(),
    );

    ns_arg.result
}

/*
 * RunFunctionExecuteHook
 *
 * OAT_FUNCTION_EXECUTE object ID based event hook entrypoint
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RunFunctionExecuteHook(objectId: Oid) {
    /* caller should check, but just in case... */
    Assert!((&raw const object_access_hook).read().is_some());

    object_access_hook.unwrap_unchecked()(
        OAT_FUNCTION_EXECUTE,
        ProcedureRelationId as Oid,
        objectId,
        0,
        null_mut(),
    );
}

/* String versions */

/*
 * RunObjectPostCreateHookStr
 *
 * OAT_POST_CREATE object name based event hook entrypoint
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RunObjectPostCreateHookStr(
    classId: Oid,
    objectName: *const c_char,
    subId: c_int,
    is_internal: bool,
) {
    /* uninitialized in the C */
    let mut pc_arg: ObjectAccessPostCreate = core::mem::zeroed();

    /* caller should check, but just in case... */
    Assert!((&raw const object_access_hook_str).read().is_some());

    memset(
        (&raw mut pc_arg).cast::<c_void>(),
        0,
        size_of::<ObjectAccessPostCreate>(),
    );
    pc_arg.is_internal = is_internal;

    object_access_hook_str.unwrap_unchecked()(
        OAT_POST_CREATE,
        classId,
        objectName,
        subId,
        (&raw mut pc_arg).cast::<c_void>(),
    );
}

/*
 * RunObjectDropHookStr
 *
 * OAT_DROP object name based event hook entrypoint
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RunObjectDropHookStr(
    classId: Oid,
    objectName: *const c_char,
    subId: c_int,
    dropflags: c_int,
) {
    /* uninitialized in the C */
    let mut drop_arg: ObjectAccessDrop = core::mem::zeroed();

    /* caller should check, but just in case... */
    Assert!((&raw const object_access_hook_str).read().is_some());

    memset(
        (&raw mut drop_arg).cast::<c_void>(),
        0,
        size_of::<ObjectAccessDrop>(),
    );
    drop_arg.dropflags = dropflags;

    object_access_hook_str.unwrap_unchecked()(
        OAT_DROP,
        classId,
        objectName,
        subId,
        (&raw mut drop_arg).cast::<c_void>(),
    );
}

/*
 * RunObjectTruncateHookStr
 *
 * OAT_TRUNCATE object name based event hook entrypoint
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RunObjectTruncateHookStr(objectName: *const c_char) {
    /* caller should check, but just in case... */
    Assert!((&raw const object_access_hook_str).read().is_some());

    object_access_hook_str.unwrap_unchecked()(
        OAT_TRUNCATE,
        RelationRelationId as Oid,
        objectName,
        0,
        null_mut(),
    );
}

/*
 * RunObjectPostAlterHookStr
 *
 * OAT_POST_ALTER object name based event hook entrypoint
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RunObjectPostAlterHookStr(
    classId: Oid,
    objectName: *const c_char,
    subId: c_int,
    auxiliaryId: Oid,
    is_internal: bool,
) {
    /* uninitialized in the C */
    let mut pa_arg: ObjectAccessPostAlter = core::mem::zeroed();

    /* caller should check, but just in case... */
    Assert!((&raw const object_access_hook_str).read().is_some());

    memset(
        (&raw mut pa_arg).cast::<c_void>(),
        0,
        size_of::<ObjectAccessPostAlter>(),
    );
    pa_arg.auxiliary_id = auxiliaryId;
    pa_arg.is_internal = is_internal;

    object_access_hook_str.unwrap_unchecked()(
        OAT_POST_ALTER,
        classId,
        objectName,
        subId,
        (&raw mut pa_arg).cast::<c_void>(),
    );
}

/*
 * RunNamespaceSearchHookStr
 *
 * OAT_NAMESPACE_SEARCH object name based event hook entrypoint
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RunNamespaceSearchHookStr(
    objectName: *const c_char,
    ereport_on_violation: bool,
) -> bool {
    /* uninitialized in the C */
    let mut ns_arg: ObjectAccessNamespaceSearch = core::mem::zeroed();

    /* caller should check, but just in case... */
    Assert!((&raw const object_access_hook_str).read().is_some());

    memset(
        (&raw mut ns_arg).cast::<c_void>(),
        0,
        size_of::<ObjectAccessNamespaceSearch>(),
    );
    ns_arg.ereport_on_violation = ereport_on_violation;
    ns_arg.result = true;

    object_access_hook_str.unwrap_unchecked()(
        OAT_NAMESPACE_SEARCH,
        NamespaceRelationId as Oid,
        objectName,
        0,
        (&raw mut ns_arg).cast::<c_void>(),
    );

    ns_arg.result
}

/*
 * RunFunctionExecuteHookStr
 *
 * OAT_FUNCTION_EXECUTE object name based event hook entrypoint
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RunFunctionExecuteHookStr(objectName: *const c_char) {
    /* caller should check, but just in case... */
    Assert!((&raw const object_access_hook_str).read().is_some());

    object_access_hook_str.unwrap_unchecked()(
        OAT_FUNCTION_EXECUTE,
        ProcedureRelationId as Oid,
        objectName,
        0,
        null_mut(),
    );
}
