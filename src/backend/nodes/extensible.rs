/*-------------------------------------------------------------------------
 *
 * extensible.rs
 *	  Support for extensible node types
 *
 * Loadable modules can define what are in effect new types of nodes using
 * the routines in this file.  All such nodes are flagged T_ExtensibleNode,
 * with the extnodename field distinguishing the specific type.  Use
 * RegisterExtensibleNodeMethods to register a new type of extensible node,
 * and GetExtensibleNodeMethods to get information about a previously
 * registered type of extensible node.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/nodes/extensible.rs
 *
 * Ported from extensible.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_void};
use core::mem::{MaybeUninit, size_of};

use pg_sys::libc::strlen;
use pg_sys::*;

pg_check_decl!(RegisterExtensibleNodeMethods(_));
pg_check_decl!(RegisterCustomScanMethods(_));
pg_check_decl!(GetExtensibleNodeMethods(_, _));
pg_check_decl!(GetCustomScanMethods(_, _));

static mut extensible_node_methods: *mut HTAB = core::ptr::null_mut();
static mut custom_scan_methods: *mut HTAB = core::ptr::null_mut();

#[repr(C)]
struct ExtensibleNodeEntry {
    extnodename: [c_char; EXTNODENAME_MAX_LEN as usize],
    extnodemethods: *const c_void,
}

/*
 * An internal function to register a new callback structure
 */
unsafe fn RegisterExtensibleNodeEntry(
    p_htable: *mut *mut HTAB,
    htable_label: *const c_char,
    extnodename: *const c_char,
    extnodemethods: *const c_void,
) {
    pg_func!(RegisterExtensibleNodeEntry);
    let entry: *mut ExtensibleNodeEntry;
    let mut found: bool = false;

    if (*p_htable).is_null() {
        let mut ctl = MaybeUninit::<HASHCTL>::uninit();

        (*ctl.as_mut_ptr()).keysize = EXTNODENAME_MAX_LEN as Size;
        (*ctl.as_mut_ptr()).entrysize = size_of::<ExtensibleNodeEntry>();

        *p_htable = hash_create(htable_label, 100, ctl.as_ptr(), HASH_ELEM | HASH_STRINGS);
    }

    if strlen(extnodename) >= EXTNODENAME_MAX_LEN as usize {
        elog!(ERROR, "extensible node name is too long");
    }

    entry = hash_search(
        *p_htable,
        extnodename as *const c_void,
        HASH_ENTER,
        &raw mut found,
    ) as *mut ExtensibleNodeEntry;
    if found {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!("extensible node type \"%s\" already exists", extnodename)
        );
    }

    (*entry).extnodemethods = extnodemethods;
}

/*
 * Register a new type of extensible node.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RegisterExtensibleNodeMethods(methods: *const ExtensibleNodeMethods) {
    RegisterExtensibleNodeEntry(
        &raw mut extensible_node_methods,
        c"Extensible Node Methods".as_ptr(),
        (*methods).extnodename,
        methods as *const c_void,
    );
}

/*
 * Register a new type of custom scan node
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RegisterCustomScanMethods(methods: *const CustomScanMethods) {
    RegisterExtensibleNodeEntry(
        &raw mut custom_scan_methods,
        c"Custom Scan Methods".as_ptr(),
        (*methods).CustomName,
        methods as *const c_void,
    );
}

/*
 * An internal routine to get an ExtensibleNodeEntry by the given identifier
 */
unsafe fn GetExtensibleNodeEntry(
    htable: *mut HTAB,
    extnodename: *const c_char,
    missing_ok: bool,
) -> *const c_void {
    pg_func!(GetExtensibleNodeEntry);
    let mut entry: *mut ExtensibleNodeEntry = core::ptr::null_mut();

    if !htable.is_null() {
        entry = hash_search(
            htable,
            extnodename as *const c_void,
            HASH_FIND,
            core::ptr::null_mut(),
        ) as *mut ExtensibleNodeEntry;
    }
    if entry.is_null() {
        if missing_ok {
            return core::ptr::null();
        }
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "ExtensibleNodeMethods \"%s\" was not registered",
                extnodename
            )
        );
    }

    (*entry).extnodemethods
}

/*
 * Get the methods for a given type of extensible node.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetExtensibleNodeMethods(
    extnodename: *const c_char,
    missing_ok: bool,
) -> *const ExtensibleNodeMethods {
    GetExtensibleNodeEntry(extensible_node_methods, extnodename, missing_ok)
        as *const ExtensibleNodeMethods
}

/*
 * Get the methods for a given name of CustomScanMethods
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetCustomScanMethods(
    CustomName: *const c_char,
    missing_ok: bool,
) -> *const CustomScanMethods {
    GetExtensibleNodeEntry(custom_scan_methods, CustomName, missing_ok) as *const CustomScanMethods
}
