/*-------------------------------------------------------------------------
 *
 * pg_namespace.rs
 *	  routines to support manipulation of the pg_namespace relation
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/catalog/pg_namespace.rs
 *
 * Ported from pg_namespace.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::mem::MaybeUninit;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(NamespaceCreate(_, _, _));

/* ----------------
 * NamespaceCreate
 *
 * Create a namespace (schema) with the given name and owner OID.
 *
 * If isTemp is true, this schema is a per-backend schema for holding
 * temporary tables.  Currently, it is used to prevent it from being
 * linked as a member of any active extension.  (If someone does CREATE
 * TEMP TABLE in an extension script, we don't want the temp schema to
 * become part of the extension). And to avoid checking for default ACL
 * for temp namespace (as it is not necessary).
 * ---------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn NamespaceCreate(
    nspName: *const c_char,
    ownerId: Oid,
    isTemp: bool,
) -> Oid {
    pg_func!(NamespaceCreate);

    let nspdesc: Relation;
    let tup: HeapTuple;
    let nspoid: Oid;
    let mut nulls: [bool; Natts_pg_namespace as usize] = [false; Natts_pg_namespace as usize];
    let mut values: [Datum; Natts_pg_namespace as usize] = [0; Natts_pg_namespace as usize];
    let mut nname = MaybeUninit::<NameData>::uninit();
    let tupDesc: TupleDesc;
    /* uninitialized in the C */
    let mut myself: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let mut i: c_int;
    let nspacl: *mut Acl;

    /* sanity checks */
    if nspName.is_null() {
        elog!(ERROR, "no namespace name supplied");
    }

    /* make sure there is no existing namespace of same name */
    if SearchSysCacheExists1(NAMESPACENAME, PointerGetDatum(nspName)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_SCHEMA),
            errmsg!("schema \"%s\" already exists", nspName)
        );
    }

    if !isTemp {
        nspacl = get_user_default_acl(OBJECT_SCHEMA, ownerId, InvalidOid);
    } else {
        nspacl = null_mut();
    }

    nspdesc = table_open(NamespaceRelationId as Oid, RowExclusiveLock);
    tupDesc = (*nspdesc).rd_att;

    /* initialize nulls and values */
    i = 0;
    while i < Natts_pg_namespace {
        nulls[i as usize] = false;
        values[i as usize] = 0 as Datum;
        i += 1;
    }

    nspoid = GetNewOidWithIndex(
        nspdesc,
        NamespaceOidIndexId as Oid,
        Anum_pg_namespace_oid as AttrNumber,
    );
    values[(Anum_pg_namespace_oid - 1) as usize] = ObjectIdGetDatum(nspoid);
    namestrcpy(nname.as_mut_ptr(), nspName);
    values[(Anum_pg_namespace_nspname - 1) as usize] = NameGetDatum(nname.as_ptr());
    values[(Anum_pg_namespace_nspowner - 1) as usize] = ObjectIdGetDatum(ownerId);
    if !nspacl.is_null() {
        values[(Anum_pg_namespace_nspacl - 1) as usize] = PointerGetDatum(nspacl);
    } else {
        nulls[(Anum_pg_namespace_nspacl - 1) as usize] = true;
    }

    tup = heap_form_tuple(tupDesc, values.as_ptr(), nulls.as_ptr());

    CatalogTupleInsert(nspdesc, tup);
    Assert!(OidIsValid(nspoid));

    table_close(nspdesc, RowExclusiveLock);

    /* Record dependencies */
    myself.classId = NamespaceRelationId as Oid;
    myself.objectId = nspoid;
    myself.objectSubId = 0;

    /* dependency on owner */
    recordDependencyOnOwner(NamespaceRelationId as Oid, nspoid, ownerId);

    /* dependencies on roles mentioned in default ACL */
    recordDependencyOnNewAcl(NamespaceRelationId as Oid, nspoid, 0, ownerId, nspacl);

    /* dependency on extension ... but not for magic temp schemas */
    if !isTemp {
        recordDependencyOnCurrentExtension(&raw const myself, false);
    }

    /* Post creation hook for new schema */
    InvokeObjectPostCreateHook(NamespaceRelationId as Oid, nspoid, 0);

    nspoid
}
