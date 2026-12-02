/*-------------------------------------------------------------------------
 *
 * extendplan.rs
 *	  Extend core planner objects with additional private state
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994-5, Regents of the University of California
 *
 * The interfaces defined in this file make it possible for loadable
 * modules to store their own private state inside of key planner data
 * structures -- specifically, the PlannerGlobal, PlannerInfo, and
 * RelOptInfo structures. This can make it much easier to write
 * reasonably efficient planner extensions; for instance, code that
 * uses set_join_pathlist_hook can arrange to compute a key intermediate
 * result once per joinrel rather than on every call.
 *
 * IDENTIFICATION
 *	  src/backend/optimizer/util/extendplan.rs
 *
 * Ported from extendplan.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::strcmp;
use pg_sys::*;

pg_check_decl!(GetPlannerExtensionId(_));
pg_check_decl!(SetPlannerGlobalExtensionState(_, _, _));
pg_check_decl!(SetPlannerInfoExtensionState(_, _, _));
pg_check_decl!(SetRelOptInfoExtensionState(_, _, _));

static mut PlannerExtensionNameArray: *mut *const c_char = null_mut();
static mut PlannerExtensionNamesAssigned: c_int = 0;
static mut PlannerExtensionNamesAllocated: c_int = 0;

/*
 * Map the name of a planner extension to an integer ID.
 *
 * Within the lifetime of a particular backend, the same name will be mapped
 * to the same ID every time. IDs are not stable across backends. Use the ID
 * that you get from this function to call the remaining functions in this
 * file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetPlannerExtensionId(extension_name: *const c_char) -> c_int {
    /* Search for an existing extension by this name; if found, return ID. */
    let mut i: c_int = 0;
    while i < PlannerExtensionNamesAssigned {
        if strcmp(
            *PlannerExtensionNameArray.offset(i as isize),
            extension_name,
        ) == 0
        {
            return i;
        }
        i += 1;
    }

    /* If there is no array yet, create one. */
    if PlannerExtensionNameArray.is_null() {
        PlannerExtensionNamesAllocated = 16;
        PlannerExtensionNameArray = MemoryContextAlloc(
            TopMemoryContext,
            PlannerExtensionNamesAllocated as Size * size_of::<*mut c_char>(),
        ) as *mut *const c_char;
    }

    /* If there's an array but it's currently full, expand it. */
    if PlannerExtensionNamesAssigned >= PlannerExtensionNamesAllocated {
        let i: c_int = pg_nextpower2_32((PlannerExtensionNamesAssigned + 1) as uint32) as c_int;

        PlannerExtensionNameArray = repalloc(
            PlannerExtensionNameArray as *mut c_void,
            i as Size * size_of::<*mut c_char>(),
        ) as *mut *const c_char;
        PlannerExtensionNamesAllocated = i;
    }

    /* Assign and return new ID. */
    *PlannerExtensionNameArray.offset(PlannerExtensionNamesAssigned as isize) = extension_name;
    let id: c_int = PlannerExtensionNamesAssigned; /* the C's post-increment */
    PlannerExtensionNamesAssigned += 1;
    id
}

/*
 * Store extension-specific state into a PlannerGlobal.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetPlannerGlobalExtensionState(
    glob: *mut PlannerGlobal,
    extension_id: c_int,
    opaque: *mut c_void,
) {
    Assert!(extension_id >= 0);

    /* If there is no array yet, create one. */
    if (*glob).extension_state.is_null() {
        let planner_cxt: MemoryContext;
        let sz: Size;

        planner_cxt = GetMemoryChunkContext(glob as *mut c_void);
        (*glob).extension_state_allocated =
            Max(4 as uint32, pg_nextpower2_32((extension_id + 1) as uint32)) as c_int;
        sz = (*glob).extension_state_allocated as Size * size_of::<*mut c_void>();
        (*glob).extension_state = MemoryContextAllocZero(planner_cxt, sz) as *mut *mut c_void;
    }

    /* If there's an array but it's currently full, expand it. */
    if extension_id >= (*glob).extension_state_allocated {
        let i: c_int;

        i = pg_nextpower2_32((extension_id + 1) as uint32) as c_int;
        (*glob).extension_state = repalloc0_array::<*mut c_void>(
            (*glob).extension_state,
            (*glob).extension_state_allocated as Size,
            i as Size,
        );
        (*glob).extension_state_allocated = i;
    }

    *(*glob).extension_state.offset(extension_id as isize) = opaque;
}

/*
 * Store extension-specific state into a PlannerInfo.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetPlannerInfoExtensionState(
    root: *mut PlannerInfo,
    extension_id: c_int,
    opaque: *mut c_void,
) {
    Assert!(extension_id >= 0);

    /* If there is no array yet, create one. */
    if (*root).extension_state.is_null() {
        let sz: Size;

        (*root).extension_state_allocated =
            Max(4 as uint32, pg_nextpower2_32((extension_id + 1) as uint32)) as c_int;
        sz = (*root).extension_state_allocated as Size * size_of::<*mut c_void>();
        (*root).extension_state =
            MemoryContextAllocZero((*root).planner_cxt, sz) as *mut *mut c_void;
    }

    /* If there's an array but it's currently full, expand it. */
    if extension_id >= (*root).extension_state_allocated {
        let i: c_int;

        i = pg_nextpower2_32((extension_id + 1) as uint32) as c_int;
        (*root).extension_state = repalloc0_array::<*mut c_void>(
            (*root).extension_state,
            (*root).extension_state_allocated as Size,
            i as Size,
        );
        (*root).extension_state_allocated = i;
    }

    *(*root).extension_state.offset(extension_id as isize) = opaque;
}

/*
 * Store extension-specific state into a RelOptInfo.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetRelOptInfoExtensionState(
    rel: *mut RelOptInfo,
    extension_id: c_int,
    opaque: *mut c_void,
) {
    Assert!(extension_id >= 0);

    /* If there is no array yet, create one. */
    if (*rel).extension_state.is_null() {
        let planner_cxt: MemoryContext;
        let sz: Size;

        planner_cxt = GetMemoryChunkContext(rel as *mut c_void);
        (*rel).extension_state_allocated =
            Max(4 as uint32, pg_nextpower2_32((extension_id + 1) as uint32)) as c_int;
        sz = (*rel).extension_state_allocated as Size * size_of::<*mut c_void>();
        (*rel).extension_state = MemoryContextAllocZero(planner_cxt, sz) as *mut *mut c_void;
    }

    /* If there's an array but it's currently full, expand it. */
    if extension_id >= (*rel).extension_state_allocated {
        let i: c_int;

        i = pg_nextpower2_32((extension_id + 1) as uint32) as c_int;
        (*rel).extension_state = repalloc0_array::<*mut c_void>(
            (*rel).extension_state,
            (*rel).extension_state_allocated as Size,
            i as Size,
        );
        (*rel).extension_state_allocated = i;
    }

    *(*rel).extension_state.offset(extension_id as isize) = opaque;
}
