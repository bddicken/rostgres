/*-------------------------------------------------------------------------
 *
 * pg_largeobject.rs
 *	  routines to support manipulation of the pg_largeobject relation
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/catalog/pg_largeobject.rs
 *
 * Ported from pg_largeobject.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_void;
use core::mem::{MaybeUninit, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(LargeObjectCreate(_));
pg_check_decl!(LargeObjectDrop(_));
pg_check_decl!(LargeObjectExists(_));
pg_check_decl!(LargeObjectExistsWithSnapshot(_, _));

/*
 * Create a large object having the given LO identifier.
 *
 * We create a new large object by inserting an entry into
 * pg_largeobject_metadata without any data pages, so that the object
 * will appear to exist with size 0.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LargeObjectCreate(loid: Oid) -> Oid {
    let pg_lo_meta: Relation;
    let ntup: HeapTuple;
    let loid_new: Oid;
    let mut values: [Datum; Natts_pg_largeobject_metadata as usize] =
        [0; Natts_pg_largeobject_metadata as usize];
    let mut nulls: [bool; Natts_pg_largeobject_metadata as usize] =
        [false; Natts_pg_largeobject_metadata as usize];
    let ownerId: Oid;
    let lomacl: *mut Acl;

    pg_lo_meta = table_open(LargeObjectMetadataRelationId as Oid, RowExclusiveLock);

    /*
     * Insert metadata of the largeobject
     */
    memset(values.as_mut_ptr() as *mut c_void, 0, size_of_val(&values));
    memset(
        nulls.as_mut_ptr() as *mut c_void,
        false as _,
        size_of_val(&nulls),
    );

    if OidIsValid(loid) {
        loid_new = loid;
    } else {
        loid_new = GetNewOidWithIndex(
            pg_lo_meta,
            LargeObjectMetadataOidIndexId as Oid,
            Anum_pg_largeobject_metadata_oid as AttrNumber,
        );
    }
    ownerId = GetUserId();
    lomacl = get_user_default_acl(OBJECT_LARGEOBJECT, ownerId, InvalidOid);

    values[(Anum_pg_largeobject_metadata_oid - 1) as usize] = ObjectIdGetDatum(loid_new);
    values[(Anum_pg_largeobject_metadata_lomowner - 1) as usize] = ObjectIdGetDatum(ownerId);

    if !lomacl.is_null() {
        values[(Anum_pg_largeobject_metadata_lomacl - 1) as usize] = PointerGetDatum(lomacl);
    } else {
        nulls[(Anum_pg_largeobject_metadata_lomacl - 1) as usize] = true;
    }

    ntup = heap_form_tuple(
        RelationGetDescr(pg_lo_meta),
        values.as_ptr(),
        nulls.as_ptr(),
    );

    CatalogTupleInsert(pg_lo_meta, ntup);

    heap_freetuple(ntup);

    table_close(pg_lo_meta, RowExclusiveLock);

    /* dependencies on roles mentioned in default ACL */
    recordDependencyOnNewAcl(LargeObjectRelationId as Oid, loid_new, 0, ownerId, lomacl);

    loid_new
}

/*
 * Drop a large object having the given LO identifier.  Both the data pages
 * and metadata must be dropped.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LargeObjectDrop(loid: Oid) {
    pg_func!(LargeObjectDrop);

    let pg_lo_meta: Relation;
    let pg_largeobject: Relation;
    let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let mut scan: SysScanDesc;
    let mut tuple: HeapTuple;

    pg_lo_meta = table_open(LargeObjectMetadataRelationId as Oid, RowExclusiveLock);

    pg_largeobject = table_open(LargeObjectRelationId as Oid, RowExclusiveLock);

    /*
     * Delete an entry from pg_largeobject_metadata
     */
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_largeobject_metadata_oid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(loid),
    );

    scan = systable_beginscan(
        pg_lo_meta,
        LargeObjectMetadataOidIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    tuple = systable_getnext(scan);
    if !HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("large object %u does not exist", loid)
        );
    }

    CatalogTupleDelete(pg_lo_meta, &raw const (*tuple).t_self);

    systable_endscan(scan);

    /*
     * Delete all the associated entries from pg_largeobject
     */
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_largeobject_loid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(loid),
    );

    scan = systable_beginscan(
        pg_largeobject,
        LargeObjectLOidPNIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );
    loop {
        tuple = systable_getnext(scan);
        if !HeapTupleIsValid(tuple) {
            break;
        }
        CatalogTupleDelete(pg_largeobject, &raw const (*tuple).t_self);
    }

    systable_endscan(scan);

    table_close(pg_largeobject, RowExclusiveLock);

    table_close(pg_lo_meta, RowExclusiveLock);
}

/*
 * LargeObjectExists
 *
 * We don't use the system cache for large object metadata, for fear of
 * using too much local memory.
 *
 * This function always scans the system catalog using an up-to-date snapshot,
 * so it should not be used when a large object is opened in read-only mode
 * (because large objects opened in read only mode are supposed to be viewed
 * relative to the caller's snapshot, whereas in read-write mode they are
 * relative to a current snapshot).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LargeObjectExists(loid: Oid) -> bool {
    LargeObjectExistsWithSnapshot(loid, null_mut())
}

/*
 * Same as LargeObjectExists(), except snapshot to read with can be specified.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LargeObjectExistsWithSnapshot(loid: Oid, snapshot: Snapshot) -> bool {
    let pg_lo_meta: Relation;
    let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let sd: SysScanDesc;
    let tuple: HeapTuple;
    let mut retval: bool = false;

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_largeobject_metadata_oid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(loid),
    );

    pg_lo_meta = table_open(LargeObjectMetadataRelationId as Oid, AccessShareLock);

    sd = systable_beginscan(
        pg_lo_meta,
        LargeObjectMetadataOidIndexId as Oid,
        true,
        snapshot,
        1,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    tuple = systable_getnext(sd);
    if HeapTupleIsValid(tuple) {
        retval = true;
    }

    systable_endscan(sd);

    table_close(pg_lo_meta, AccessShareLock);

    retval
}
