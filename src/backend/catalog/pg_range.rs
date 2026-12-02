/*-------------------------------------------------------------------------
 *
 * pg_range.rs
 *	  routines to support manipulation of the pg_range relation
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/catalog/pg_range.rs
 *
 * Ported from pg_range.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_void;
use core::mem::{MaybeUninit, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(RangeCreate(_, _, _, _, _, _, _, _, _, _, _, _));
pg_check_decl!(RangeDelete(_));

/*
 * RangeCreate
 *		Create an entry in pg_range.
 */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn RangeCreate(
    rangeTypeOid: Oid,
    rangeSubType: Oid,
    rangeCollation: Oid,
    rangeSubOpclass: Oid,
    rangeCanonical: RegProcedure,
    rangeSubDiff: RegProcedure,
    multirangeTypeOid: Oid,
    rangeConstruct2: RegProcedure,
    rangeConstruct3: RegProcedure,
    mltrngConstruct0: RegProcedure,
    mltrngConstruct1: RegProcedure,
    mltrngConstruct2: RegProcedure,
) {
    let pg_range: Relation;
    let mut values: [Datum; Natts_pg_range as usize] = [0; Natts_pg_range as usize];
    let mut nulls: [bool; Natts_pg_range as usize] = [false; Natts_pg_range as usize];
    let tup: HeapTuple;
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
    /* uninitialized in the C */
    let mut referencing: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let addrs: *mut ObjectAddresses;

    pg_range = table_open(RangeRelationId as Oid, RowExclusiveLock);

    memset(nulls.as_mut_ptr() as *mut c_void, 0, size_of_val(&nulls));

    /* RegProcedure is an Oid; ObjectIdGetDatum takes it as such */
    values[(Anum_pg_range_rngtypid - 1) as usize] = ObjectIdGetDatum(rangeTypeOid);
    values[(Anum_pg_range_rngsubtype - 1) as usize] = ObjectIdGetDatum(rangeSubType);
    values[(Anum_pg_range_rngcollation - 1) as usize] = ObjectIdGetDatum(rangeCollation);
    values[(Anum_pg_range_rngsubopc - 1) as usize] = ObjectIdGetDatum(rangeSubOpclass);
    values[(Anum_pg_range_rngcanonical - 1) as usize] = ObjectIdGetDatum(rangeCanonical);
    values[(Anum_pg_range_rngsubdiff - 1) as usize] = ObjectIdGetDatum(rangeSubDiff);
    values[(Anum_pg_range_rngmultitypid - 1) as usize] = ObjectIdGetDatum(multirangeTypeOid);
    values[(Anum_pg_range_rngconstruct2 - 1) as usize] = ObjectIdGetDatum(rangeConstruct2);
    values[(Anum_pg_range_rngconstruct3 - 1) as usize] = ObjectIdGetDatum(rangeConstruct3);
    values[(Anum_pg_range_rngmltconstruct0 - 1) as usize] = ObjectIdGetDatum(mltrngConstruct0);
    values[(Anum_pg_range_rngmltconstruct1 - 1) as usize] = ObjectIdGetDatum(mltrngConstruct1);
    values[(Anum_pg_range_rngmltconstruct2 - 1) as usize] = ObjectIdGetDatum(mltrngConstruct2);

    tup = heap_form_tuple(RelationGetDescr(pg_range), values.as_ptr(), nulls.as_ptr());

    CatalogTupleInsert(pg_range, tup);
    heap_freetuple(tup);

    /* record type's dependencies on range-related items */
    addrs = new_object_addresses();

    ObjectAddressSet(&raw mut myself, TypeRelationId as Oid, rangeTypeOid);

    ObjectAddressSet(&raw mut referenced, TypeRelationId as Oid, rangeSubType);
    add_exact_object_address(&raw const referenced, addrs);

    ObjectAddressSet(
        &raw mut referenced,
        OperatorClassRelationId as Oid,
        rangeSubOpclass,
    );
    add_exact_object_address(&raw const referenced, addrs);

    if OidIsValid(rangeCollation) {
        ObjectAddressSet(
            &raw mut referenced,
            CollationRelationId as Oid,
            rangeCollation,
        );
        add_exact_object_address(&raw const referenced, addrs);
    }

    if OidIsValid(rangeCanonical) {
        ObjectAddressSet(
            &raw mut referenced,
            ProcedureRelationId as Oid,
            rangeCanonical,
        );
        add_exact_object_address(&raw const referenced, addrs);
    }

    if OidIsValid(rangeSubDiff) {
        ObjectAddressSet(
            &raw mut referenced,
            ProcedureRelationId as Oid,
            rangeSubDiff,
        );
        add_exact_object_address(&raw const referenced, addrs);
    }

    record_object_address_dependencies(&raw const myself, addrs, DEPENDENCY_NORMAL);
    free_object_addresses(addrs);

    /* record multirange type's dependency on the range type */
    referencing.classId = TypeRelationId as Oid;
    referencing.objectId = multirangeTypeOid;
    referencing.objectSubId = 0;
    recordDependencyOn(
        &raw const referencing,
        &raw const myself,
        DEPENDENCY_INTERNAL,
    );

    table_close(pg_range, RowExclusiveLock);
}

/*
 * RangeDelete
 *		Remove the pg_range entry for the specified type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RangeDelete(rangeTypeOid: Oid) {
    let pg_range: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;

    pg_range = table_open(RangeRelationId as Oid, RowExclusiveLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_range_rngtypid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(rangeTypeOid),
    );

    scan = systable_beginscan(
        pg_range,
        RangeTypidIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        CatalogTupleDelete(pg_range, &raw const (*tup).t_self);
    }

    systable_endscan(scan);

    table_close(pg_range, RowExclusiveLock);
}
