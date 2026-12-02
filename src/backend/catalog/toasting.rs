/*-------------------------------------------------------------------------
 *
 * toasting.rs
 *	  This file contains routines to support creation of toast tables
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/catalog/toasting.rs
 *
 * Ported from toasting.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_void};
use core::mem::{MaybeUninit, size_of_val};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(AlterTableCreateToastTable(_, _, _));
pg_check_decl!(NewHeapCreateToastTable(_, _, _, _));
pg_check_decl!(NewRelationCreateToastTable(_, _));
pg_check_decl!(BootstrapToastTable(_, _, _));

/*
 * CreateToastTable variants
 *		If the table needs a toast table, and doesn't already have one,
 *		then create a toast table for it.
 *
 * reloptions for the toast table can be passed, too.  Pass (Datum) 0
 * for default reloptions.
 *
 * We expect the caller to have verified that the relation is a table and have
 * already done any necessary permission checks.  Callers expect this function
 * to end with CommandCounterIncrement if it makes any changes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterTableCreateToastTable(
    relOid: Oid,
    reloptions: Datum,
    lockmode: LOCKMODE,
) {
    CheckAndCreateToastTable(relOid, reloptions, lockmode, true, InvalidOid);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn NewHeapCreateToastTable(
    relOid: Oid,
    reloptions: Datum,
    lockmode: LOCKMODE,
    OIDOldToast: Oid,
) {
    CheckAndCreateToastTable(relOid, reloptions, lockmode, false, OIDOldToast);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn NewRelationCreateToastTable(relOid: Oid, reloptions: Datum) {
    CheckAndCreateToastTable(relOid, reloptions, AccessExclusiveLock, false, InvalidOid);
}

unsafe fn CheckAndCreateToastTable(
    relOid: Oid,
    reloptions: Datum,
    lockmode: LOCKMODE,
    check: bool,
    OIDOldToast: Oid,
) {
    let rel: Relation;

    rel = table_open(relOid, lockmode);

    /* create_toast_table does all the work */
    let _ = create_toast_table(
        rel,
        InvalidOid,
        InvalidOid,
        reloptions,
        lockmode,
        check,
        OIDOldToast,
    );

    table_close(rel, NoLock);
}

/*
 * Create a toast table during bootstrap
 *
 * Here we need to prespecify the OIDs of the toast table and its index
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BootstrapToastTable(
    relName: *mut c_char,
    toastOid: Oid,
    toastIndexOid: Oid,
) {
    pg_func!(BootstrapToastTable);

    let rel: Relation;

    rel = table_openrv(makeRangeVar(null_mut(), relName, -1), AccessExclusiveLock);

    if (*(*rel).rd_rel).relkind != RELKIND_RELATION as c_char
        && (*(*rel).rd_rel).relkind != RELKIND_MATVIEW as c_char
    {
        elog!(ERROR, "\"%s\" is not a table or materialized view", relName);
    }

    /* create_toast_table does all the work */
    if !create_toast_table(
        rel,
        toastOid,
        toastIndexOid,
        0 as Datum,
        AccessExclusiveLock,
        false,
        InvalidOid,
    ) {
        elog!(ERROR, "\"%s\" does not require a toast table", relName);
    }

    table_close(rel, NoLock);
}

/*
 * create_toast_table --- internal workhorse
 *
 * rel is already opened and locked
 * toastOid and toastIndexOid are normally InvalidOid, but during
 * bootstrap they can be nonzero to specify hand-assigned OIDs
 */
#[allow(clippy::too_many_arguments)]
unsafe fn create_toast_table(
    rel: Relation,
    toastOid: Oid,
    toastIndexOid: Oid,
    reloptions: Datum,
    lockmode: LOCKMODE,
    check: bool,
    OIDOldToast: Oid,
) -> bool {
    pg_func!(create_toast_table);

    let relOid: Oid = RelationGetRelid(rel);
    /* uninitialized in the C; set by both branches below */
    let mut reltup: HeapTuple = null_mut();
    let tupdesc: TupleDesc;
    let shared_relation: bool;
    let mapped_relation: bool;
    let toast_rel: Relation;
    let class_rel: Relation;
    let toast_relid: Oid;
    let namespaceid: Oid;
    let mut toast_relname: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];
    let mut toast_idxname: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];
    let indexInfo: *mut IndexInfo;
    let mut collationIds: [Oid; 2] = [0; 2];
    let mut opclassIds: [Oid; 2] = [0; 2];
    let mut coloptions: [int16; 2] = [0; 2];
    /* uninitialized in the C */
    let mut baseobject: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    /* uninitialized in the C */
    let mut toastobject: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    /*
     * Is it already toasted?
     */
    if (*(*rel).rd_rel).reltoastrelid != InvalidOid {
        return false;
    }

    /*
     * Check to see whether the table actually needs a TOAST table.
     */
    if !IsBinaryUpgrade {
        /* Normal mode, normal check */
        if !needs_toast_table(rel) {
            return false;
        }
    } else {
        /*
         * In binary-upgrade mode, create a TOAST table if and only if
         * pg_upgrade told us to (ie, a TOAST table OID has been provided).
         *
         * This indicates that the old cluster had a TOAST table for the
         * current table.  We must create a TOAST table to receive the old
         * TOAST file, even if the table seems not to need one.
         *
         * Contrariwise, if the old cluster did not have a TOAST table, we
         * should be able to get along without one even if the new version's
         * needs_toast_table rules suggest we should have one.  There is a lot
         * of daylight between where we will create a TOAST table and where
         * one is really necessary to avoid failures, so small cross-version
         * differences in the when-to-create heuristic shouldn't be a problem.
         * If we tried to create a TOAST table anyway, we would have the
         * problem that it might take up an OID that will conflict with some
         * old-cluster table we haven't seen yet.
         */
        if !OidIsValid(binary_upgrade_next_toast_pg_class_oid) {
            return false;
        }
    }

    /*
     * If requested check lockmode is sufficient. This is a cross check in
     * case of errors or conflicting decisions in earlier code.
     */
    if check && lockmode != AccessExclusiveLock {
        elog!(ERROR, "AccessExclusiveLock required to add toast table.");
    }

    /*
     * Create the toast table and its index
     */
    snprintf!(
        toast_relname.as_mut_ptr(),
        size_of_val(&toast_relname),
        "pg_toast_%u",
        relOid
    );
    snprintf!(
        toast_idxname.as_mut_ptr(),
        size_of_val(&toast_idxname),
        "pg_toast_%u_index",
        relOid
    );

    /* this is pretty painful...  need a tuple descriptor */
    tupdesc = CreateTemplateTupleDesc(3);
    TupleDescInitEntry(
        tupdesc,
        1 as AttrNumber,
        c"chunk_id".as_ptr(),
        OIDOID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        2 as AttrNumber,
        c"chunk_seq".as_ptr(),
        INT4OID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        tupdesc,
        3 as AttrNumber,
        c"chunk_data".as_ptr(),
        BYTEAOID as Oid,
        -1,
        0,
    );

    /*
     * Ensure that the toast table doesn't itself get toasted, or we'll be
     * toast :-(.  This is essential for chunk_data because type bytea is
     * toastable; hit the other two just to be sure.
     */
    (*TupleDescAttr(tupdesc, 0)).attstorage = TYPSTORAGE_PLAIN as c_char;
    (*TupleDescAttr(tupdesc, 1)).attstorage = TYPSTORAGE_PLAIN as c_char;
    (*TupleDescAttr(tupdesc, 2)).attstorage = TYPSTORAGE_PLAIN as c_char;

    /* Toast field should not be compressed */
    (*TupleDescAttr(tupdesc, 0)).attcompression = InvalidCompressionMethod as c_char;
    (*TupleDescAttr(tupdesc, 1)).attcompression = InvalidCompressionMethod as c_char;
    (*TupleDescAttr(tupdesc, 2)).attcompression = InvalidCompressionMethod as c_char;

    populate_compact_attribute(tupdesc, 0);
    populate_compact_attribute(tupdesc, 1);
    populate_compact_attribute(tupdesc, 2);

    TupleDescFinalize(tupdesc);

    /*
     * Toast tables for regular relations go in pg_toast; those for temp
     * relations go into the per-backend temp-toast-table namespace.
     */
    if isTempOrTempToastNamespace((*(*rel).rd_rel).relnamespace) {
        namespaceid = GetTempToastNamespace();
    } else {
        namespaceid = PG_TOAST_NAMESPACE as Oid;
    }

    /* Toast table is shared if and only if its parent is. */
    shared_relation = (*(*rel).rd_rel).relisshared;

    /* It's mapped if and only if its parent is, too */
    mapped_relation = RelationIsMapped(rel);

    toast_relid = heap_create_with_catalog(
        toast_relname.as_ptr(),
        namespaceid,
        (*(*rel).rd_rel).reltablespace,
        toastOid,
        InvalidOid,
        InvalidOid,
        (*(*rel).rd_rel).relowner,
        table_relation_toast_am(rel),
        tupdesc,
        NIL,
        RELKIND_TOASTVALUE as c_char,
        (*(*rel).rd_rel).relpersistence,
        shared_relation,
        mapped_relation,
        ONCOMMIT_NOOP,
        reloptions,
        false,
        true,
        true,
        OIDOldToast,
        null_mut(),
    );
    Assert!(toast_relid != InvalidOid);

    /* make the toast relation visible, else table_open will fail */
    CommandCounterIncrement();

    /* ShareLock is not really needed here, but take it anyway */
    toast_rel = table_open(toast_relid, ShareLock);

    /*
     * Create unique index on chunk_id, chunk_seq.
     *
     * NOTE: the normal TOAST access routines could actually function with a
     * single-column index on chunk_id only. However, the slice access
     * routines use both columns for faster access to an individual chunk. In
     * addition, we want it to be unique as a check against the possibility of
     * duplicate TOAST chunk OIDs. The index might also be a little more
     * efficient this way, since btree isn't all that happy with large numbers
     * of equal keys.
     */

    indexInfo = makeNode::<IndexInfo>(T_IndexInfo);
    (*indexInfo).ii_NumIndexAttrs = 2;
    (*indexInfo).ii_NumIndexKeyAttrs = 2;
    (*indexInfo).ii_IndexAttrNumbers[0] = 1;
    (*indexInfo).ii_IndexAttrNumbers[1] = 2;
    (*indexInfo).ii_Expressions = NIL;
    (*indexInfo).ii_ExpressionsState = NIL;
    (*indexInfo).ii_Predicate = NIL;
    (*indexInfo).ii_PredicateState = null_mut();
    (*indexInfo).ii_ExclusionOps = null_mut();
    (*indexInfo).ii_ExclusionProcs = null_mut();
    (*indexInfo).ii_ExclusionStrats = null_mut();
    (*indexInfo).ii_Unique = true;
    (*indexInfo).ii_NullsNotDistinct = false;
    (*indexInfo).ii_ReadyForInserts = true;
    (*indexInfo).ii_CheckedUnchanged = false;
    (*indexInfo).ii_IndexUnchanged = false;
    (*indexInfo).ii_Concurrent = false;
    (*indexInfo).ii_BrokenHotChain = false;
    (*indexInfo).ii_ParallelWorkers = 0;
    (*indexInfo).ii_Am = BTREE_AM_OID as Oid;
    (*indexInfo).ii_AmCache = null_mut();
    (*indexInfo).ii_Context = CurrentMemoryContext;

    collationIds[0] = InvalidOid;
    collationIds[1] = InvalidOid;

    opclassIds[0] = OID_BTREE_OPS_OID as Oid;
    opclassIds[1] = INT4_BTREE_OPS_OID as Oid;

    coloptions[0] = 0;
    coloptions[1] = 0;

    /*
     * Don't let index creation overwrite progress information for the command
     * that caused the TOAST table to be created.
     */
    index_create(
        toast_rel,
        toast_idxname.as_ptr(),
        toastIndexOid,
        InvalidOid,
        InvalidOid,
        InvalidOid,
        indexInfo,
        list_make2(
            c"chunk_id".as_ptr() as *mut c_char,
            c"chunk_seq".as_ptr() as *mut c_char,
        ),
        BTREE_AM_OID as Oid,
        (*(*rel).rd_rel).reltablespace,
        collationIds.as_ptr(),
        opclassIds.as_ptr(),
        null_mut(),
        coloptions.as_ptr(),
        null_mut(),
        0 as Datum,
        /* an int; converted to the uint16 parameter */
        (INDEX_CREATE_IS_PRIMARY | INDEX_CREATE_SUPPRESS_PROGRESS) as uint16,
        0,
        true,
        true,
        null_mut(),
    );

    table_close(toast_rel, NoLock);

    /*
     * Store the toast table's OID in the parent relation's pg_class row
     */
    class_rel = table_open(RelationRelationId as Oid, RowExclusiveLock);

    if !IsBootstrapProcessingMode() {
        /* normal case, use a transactional update */
        reltup = SearchSysCacheCopy1(RELOID, ObjectIdGetDatum(relOid));
        if !HeapTupleIsValid(reltup) {
            elog!(ERROR, "cache lookup failed for relation %u", relOid);
        }

        (*(GETSTRUCT(reltup) as Form_pg_class)).reltoastrelid = toast_relid;

        CatalogTupleUpdate(class_rel, &raw const (*reltup).t_self, reltup);
    } else {
        /* While bootstrapping, we cannot UPDATE, so overwrite in-place */

        let mut key = MaybeUninit::<[ScanKeyData; 1]>::uninit();
        let mut state: *mut c_void = null_mut();

        ScanKeyInit(
            key.as_mut_ptr().cast::<ScanKeyData>(),
            Anum_pg_class_oid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(relOid),
        );
        systable_inplace_update_begin(
            class_rel,
            ClassOidIndexId as Oid,
            true,
            null_mut(),
            1,
            key.as_ptr().cast::<ScanKeyData>(),
            &raw mut reltup,
            &raw mut state,
        );
        if !HeapTupleIsValid(reltup) {
            elog!(ERROR, "cache lookup failed for relation %u", relOid);
        }

        (*(GETSTRUCT(reltup) as Form_pg_class)).reltoastrelid = toast_relid;

        systable_inplace_update_finish(state, reltup);
    }

    heap_freetuple(reltup);

    table_close(class_rel, RowExclusiveLock);

    /*
     * Register dependency from the toast table to the main, so that the toast
     * table will be deleted if the main is.  Skip this in bootstrap mode.
     */
    if !IsBootstrapProcessingMode() {
        baseobject.classId = RelationRelationId as Oid;
        baseobject.objectId = relOid;
        baseobject.objectSubId = 0;
        toastobject.classId = RelationRelationId as Oid;
        toastobject.objectId = toast_relid;
        toastobject.objectSubId = 0;

        recordDependencyOn(
            &raw const toastobject,
            &raw const baseobject,
            DEPENDENCY_INTERNAL,
        );
    }

    /*
     * Make changes visible
     */
    CommandCounterIncrement();

    true
}

/*
 * Check to see whether the table needs a TOAST table.
 */
unsafe fn needs_toast_table(rel: Relation) -> bool {
    /*
     * No need to create a TOAST table for partitioned tables.
     */
    if (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        return false;
    }

    /*
     * We cannot allow toasting a shared relation after initdb (because
     * there's no way to mark it toasted in other databases' pg_class).
     */
    if (*(*rel).rd_rel).relisshared && !IsBootstrapProcessingMode() {
        return false;
    }

    /*
     * Ignore attempts to create toast tables on catalog tables after initdb.
     * Which catalogs get toast tables is explicitly chosen in catalog/pg_*.h.
     * (We could get here via some ALTER TABLE command if the catalog doesn't
     * have a toast table.)
     */
    if IsCatalogRelation(rel) && !IsBootstrapProcessingMode() {
        return false;
    }

    /* Otherwise, let the AM decide. */
    table_relation_needs_toast_table(rel)
}
