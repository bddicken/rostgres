/*-------------------------------------------------------------------------
 *
 * queryenvironment.rs
 *	  Query environment, to store context-specific values like ephemeral named
 *	  relations.  Initial use is for named tuplestores for delta information
 *	  from "normal" relations.
 *
 * The initial implementation uses a list because the number of such relations
 * in any one context is expected to be very small.  If that becomes a
 * performance problem, the implementation can be changed with no other impact
 * on callers, since this is an opaque structure.  This is the reason to
 * require a create function.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/misc/queryenvironment.rs
 *
 * Ported from queryenvironment.c.
 *
 * Port notes.
 *
 * struct QueryEnvironment is defined here, as in the C; the header declares
 * it only, so the bindings have it as an opaque type, which this one
 * shadows.  The exported functions take and return pg_sys's pointer type
 * and convert it on entry or at the return.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_char;
use core::ptr::null_mut;

use pg_sys::libc::strcmp;
use pg_sys::*;

pg_check_decl!(create_queryEnv());
pg_check_decl!(get_visible_ENR_metadata(_, _));
pg_check_decl!(register_ENR(_, _));
pg_check_decl!(unregister_ENR(_, _));
pg_check_decl!(get_ENR(_, _));
pg_check_decl!(ENRMetadataGetTupDesc(_));

/*
 * Private state of a query environment.
 */
#[repr(C)]
struct QueryEnvironment {
    namedRelList: *mut List,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn create_queryEnv() -> *mut pg_sys::QueryEnvironment {
    return palloc0_object::<QueryEnvironment>().cast();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_visible_ENR_metadata(
    queryEnv: *mut pg_sys::QueryEnvironment,
    refname: *const c_char,
) -> EphemeralNamedRelationMetadata {
    let enr: EphemeralNamedRelation;

    Assert!(!refname.is_null());

    if queryEnv.is_null() {
        return null_mut();
    }

    enr = get_ENR(queryEnv, refname);

    if !enr.is_null() {
        return &raw mut (*enr).md;
    }

    return null_mut();
}

/*
 * Register a named relation for use in the given environment.
 *
 * If this is intended exclusively for planning purposes, the tstate field can
 * be left NULL;
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn register_ENR(
    queryEnv: *mut pg_sys::QueryEnvironment,
    enr: EphemeralNamedRelation,
) {
    let queryEnv: *mut QueryEnvironment = queryEnv.cast();

    Assert!(!enr.is_null());
    Assert!(get_ENR(queryEnv.cast(), (*enr).md.name).is_null());

    (*queryEnv).namedRelList = lappend((*queryEnv).namedRelList, enr.cast());
}

/*
 * Unregister an ephemeral relation by name.  This will probably be a rarely
 * used function, but seems like it should be provided "just in case".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn unregister_ENR(
    queryEnv: *mut pg_sys::QueryEnvironment,
    name: *const c_char,
) {
    let match_: EphemeralNamedRelation;

    match_ = get_ENR(queryEnv, name);
    if !match_.is_null() {
        let queryEnv: *mut QueryEnvironment = queryEnv.cast();
        (*queryEnv).namedRelList = list_delete((*queryEnv).namedRelList, match_.cast());
    }
}

/*
 * This returns an ENR if there is a name match in the given collection.  It
 * must quietly return NULL if no match is found.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_ENR(
    queryEnv: *mut pg_sys::QueryEnvironment,
    name: *const c_char,
) -> EphemeralNamedRelation {
    let queryEnv: *mut QueryEnvironment = queryEnv.cast();
    let mut lc: *mut ListCell;

    Assert!(!name.is_null());

    if queryEnv.is_null() {
        return null_mut();
    }

    foreach!(lc, (*queryEnv).namedRelList, {
        let enr: EphemeralNamedRelation = *lfirst(lc) as EphemeralNamedRelation;

        if strcmp((*enr).md.name, name) == 0 {
            return enr;
        }
    });

    return null_mut();
}

/*
 * Gets the TupleDesc for a Ephemeral Named Relation, based on which field was
 * filled.
 *
 * When the TupleDesc is based on a relation from the catalogs, we count on
 * that relation being used at the same time, so that appropriate locks will
 * already be held.  Locking here would be too late anyway.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ENRMetadataGetTupDesc(enrmd: EphemeralNamedRelationMetadata) -> TupleDesc {
    let tupdesc: TupleDesc;

    /* One, and only one, of these fields must be filled. */
    Assert!(((*enrmd).reliddesc == InvalidOid) != ((*enrmd).tupdesc.is_null()));

    if !(*enrmd).tupdesc.is_null() {
        tupdesc = (*enrmd).tupdesc;
    } else {
        let relation: Relation;

        relation = table_open((*enrmd).reliddesc, NoLock as LOCKMODE);
        tupdesc = (*relation).rd_att;
        table_close(relation, NoLock as LOCKMODE);
    }

    return tupdesc;
}
