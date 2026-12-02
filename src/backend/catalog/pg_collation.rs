/*-------------------------------------------------------------------------
 *
 * pg_collation.rs
 *	  routines to support manipulation of the pg_collation relation
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/catalog/pg_collation.rs
 *
 * Ported from pg_collation.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_void};
use core::mem::{MaybeUninit, size_of_val};

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(CollationCreate(_, _, _, _, _, _, _, _, _, _, _, _, _));

/*
 * CollationCreate
 *
 * Add a new tuple to pg_collation.
 *
 * if_not_exists: if true, don't fail on duplicate name, just print a notice
 * and return InvalidOid.
 * quiet: if true, don't fail on duplicate name, just silently return
 * InvalidOid (overrides if_not_exists).
 */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn CollationCreate(
    collname: *const c_char,
    collnamespace: Oid,
    collowner: Oid,
    collprovider: c_char,
    collisdeterministic: bool,
    collencoding: int32,
    collcollate: *const c_char,
    collctype: *const c_char,
    colllocale: *const c_char,
    collicurules: *const c_char,
    collversion: *const c_char,
    if_not_exists: bool,
    quiet: bool,
) -> Oid {
    pg_func!(CollationCreate);

    let rel: Relation;
    let tupDesc: TupleDesc;
    let tup: HeapTuple;
    let mut values: [Datum; Natts_pg_collation as usize] = [0; Natts_pg_collation as usize];
    let mut nulls: [bool; Natts_pg_collation as usize] = [false; Natts_pg_collation as usize];
    let mut name_name = MaybeUninit::<NameData>::uninit();
    let mut oid: Oid;
    /* uninitialized in the C */
    let mut myself: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    /* uninitialized in the C */
    let mut referenced: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    Assert!(!collname.is_null());
    Assert!(collnamespace != 0);
    Assert!(collowner != 0);
    Assert!(
        (collprovider == COLLPROVIDER_LIBC as c_char
            && !collcollate.is_null()
            && !collctype.is_null()
            && colllocale.is_null())
            || (collprovider != COLLPROVIDER_LIBC as c_char
                && collcollate.is_null()
                && collctype.is_null()
                && !colllocale.is_null())
    );

    /*
     * Make sure there is no existing collation of same name & encoding.
     *
     * This would be caught by the unique index anyway; we're just giving a
     * friendlier error message.  The unique index provides a backstop against
     * race conditions.
     */
    oid = GetSysCacheOid3(
        COLLNAMEENCNSP,
        Anum_pg_collation_oid as AttrNumber,
        PointerGetDatum(collname),
        Int32GetDatum(collencoding),
        ObjectIdGetDatum(collnamespace),
    );
    if OidIsValid(oid) {
        if quiet {
            return InvalidOid;
        } else if if_not_exists {
            /*
             * If we are in an extension script, insist that the pre-existing
             * object be a member of the extension, to avoid security risks.
             */
            ObjectAddressSet(&raw mut myself, CollationRelationId as Oid, oid);
            checkMembershipInCurrentExtension(&raw const myself);

            /* OK to skip */
            ereport!(
                NOTICE,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                if collencoding == -1 {
                    errmsg!("collation \"%s\" already exists, skipping", collname)
                } else {
                    errmsg!(
                        "collation \"%s\" for encoding \"%s\" already exists, skipping",
                        collname,
                        pg_encoding_to_char(collencoding)
                    )
                }
            );
            return InvalidOid;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                if collencoding == -1 {
                    errmsg!("collation \"%s\" already exists", collname)
                } else {
                    errmsg!(
                        "collation \"%s\" for encoding \"%s\" already exists",
                        collname,
                        pg_encoding_to_char(collencoding)
                    )
                }
            );
        }
    }

    /* open pg_collation; see below about the lock level */
    rel = table_open(CollationRelationId as Oid, ShareRowExclusiveLock);

    /*
     * Also forbid a specific-encoding collation shadowing an any-encoding
     * collation, or an any-encoding collation being shadowed (see
     * get_collation_name()).  This test is not backed up by the unique index,
     * so we take a ShareRowExclusiveLock earlier, to protect against
     * concurrent changes fooling this check.
     */
    if collencoding == -1 {
        oid = GetSysCacheOid3(
            COLLNAMEENCNSP,
            Anum_pg_collation_oid as AttrNumber,
            PointerGetDatum(collname),
            Int32GetDatum(GetDatabaseEncoding()),
            ObjectIdGetDatum(collnamespace),
        );
    } else {
        oid = GetSysCacheOid3(
            COLLNAMEENCNSP,
            Anum_pg_collation_oid as AttrNumber,
            PointerGetDatum(collname),
            Int32GetDatum(-1),
            ObjectIdGetDatum(collnamespace),
        );
    }
    if OidIsValid(oid) {
        if quiet {
            table_close(rel, NoLock);
            return InvalidOid;
        } else if if_not_exists {
            /*
             * If we are in an extension script, insist that the pre-existing
             * object be a member of the extension, to avoid security risks.
             */
            ObjectAddressSet(&raw mut myself, CollationRelationId as Oid, oid);
            checkMembershipInCurrentExtension(&raw const myself);

            /* OK to skip */
            table_close(rel, NoLock);
            ereport!(
                NOTICE,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!("collation \"%s\" already exists, skipping", collname)
            );
            return InvalidOid;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!("collation \"%s\" already exists", collname)
            );
        }
    }

    tupDesc = RelationGetDescr(rel);

    /* form a tuple */
    memset(nulls.as_mut_ptr() as *mut c_void, 0, size_of_val(&nulls));

    namestrcpy(name_name.as_mut_ptr(), collname);
    oid = GetNewOidWithIndex(
        rel,
        CollationOidIndexId as Oid,
        Anum_pg_collation_oid as AttrNumber,
    );
    values[(Anum_pg_collation_oid - 1) as usize] = ObjectIdGetDatum(oid);
    values[(Anum_pg_collation_collname - 1) as usize] = NameGetDatum(name_name.as_ptr());
    values[(Anum_pg_collation_collnamespace - 1) as usize] = ObjectIdGetDatum(collnamespace);
    values[(Anum_pg_collation_collowner - 1) as usize] = ObjectIdGetDatum(collowner);
    values[(Anum_pg_collation_collprovider - 1) as usize] = CharGetDatum(collprovider);
    values[(Anum_pg_collation_collisdeterministic - 1) as usize] =
        BoolGetDatum(collisdeterministic);
    values[(Anum_pg_collation_collencoding - 1) as usize] = Int32GetDatum(collencoding);
    if !collcollate.is_null() {
        values[(Anum_pg_collation_collcollate - 1) as usize] = CStringGetTextDatum(collcollate);
    } else {
        nulls[(Anum_pg_collation_collcollate - 1) as usize] = true;
    }
    if !collctype.is_null() {
        values[(Anum_pg_collation_collctype - 1) as usize] = CStringGetTextDatum(collctype);
    } else {
        nulls[(Anum_pg_collation_collctype - 1) as usize] = true;
    }
    if !colllocale.is_null() {
        values[(Anum_pg_collation_colllocale - 1) as usize] = CStringGetTextDatum(colllocale);
    } else {
        nulls[(Anum_pg_collation_colllocale - 1) as usize] = true;
    }
    if !collicurules.is_null() {
        values[(Anum_pg_collation_collicurules - 1) as usize] = CStringGetTextDatum(collicurules);
    } else {
        nulls[(Anum_pg_collation_collicurules - 1) as usize] = true;
    }
    if !collversion.is_null() {
        values[(Anum_pg_collation_collversion - 1) as usize] = CStringGetTextDatum(collversion);
    } else {
        nulls[(Anum_pg_collation_collversion - 1) as usize] = true;
    }

    tup = heap_form_tuple(tupDesc, values.as_ptr(), nulls.as_ptr());

    /* insert a new tuple */
    CatalogTupleInsert(rel, tup);
    Assert!(OidIsValid(oid));

    /* set up dependencies for the new collation */
    myself.classId = CollationRelationId as Oid;
    myself.objectId = oid;
    myself.objectSubId = 0;

    /* create dependency on namespace */
    referenced.classId = NamespaceRelationId as Oid;
    referenced.objectId = collnamespace;
    referenced.objectSubId = 0;
    recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_NORMAL);

    /* create dependency on owner */
    recordDependencyOnOwner(CollationRelationId as Oid, oid, collowner);

    /* dependency on extension */
    recordDependencyOnCurrentExtension(&raw const myself, false);

    /* Post creation hook for new collation */
    InvokeObjectPostCreateHook(CollationRelationId as Oid, oid, 0);

    heap_freetuple(tup);
    table_close(rel, NoLock);

    oid
}
