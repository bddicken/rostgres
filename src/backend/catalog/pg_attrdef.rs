/*-------------------------------------------------------------------------
 *
 * pg_attrdef.rs
 *	  routines to support manipulation of the pg_attrdef relation
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/catalog/pg_attrdef.rs
 *
 * Ported from pg_attrdef.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::MaybeUninit;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(StoreAttrDefault(_, _, _, _));
pg_check_decl!(RemoveAttrDefault(_, _, _, _, _));
pg_check_decl!(RemoveAttrDefaultById(_));
pg_check_decl!(GetAttrDefaultOid(_, _));
pg_check_decl!(GetAttrDefaultColumnAddress(_));

/*
 * Store a default expression for column attnum of relation rel.
 *
 * Returns the OID of the new pg_attrdef tuple.
 *
 * NB: Caller is responsible for ensuring the user has USAGE on all types expr
 * depends on.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StoreAttrDefault(
    rel: Relation,
    attnum: AttrNumber,
    expr: *mut Node,
    is_internal: bool,
) -> Oid {
    pg_func!(StoreAttrDefault);

    let adbin: *mut c_char;
    let adrel: Relation;
    let tuple: HeapTuple;
    let mut values: [Datum; Natts_pg_attrdef as usize] = [0; Natts_pg_attrdef as usize];
    static mut nulls: [bool; Natts_pg_attrdef as usize] = [false, false, false, false];
    let attrrel: Relation;
    let mut atttup: HeapTuple;
    let attStruct: Form_pg_attribute;
    let mut valuesAtt: [Datum; Natts_pg_attribute as usize] = [0; Natts_pg_attribute as usize];
    let nullsAtt: [bool; Natts_pg_attribute as usize] = [false; Natts_pg_attribute as usize];
    let mut replacesAtt: [bool; Natts_pg_attribute as usize] = [false; Natts_pg_attribute as usize];
    let attgenerated: c_char;
    let attrdefOid: Oid;
    /* uninitialized in the C */
    let mut colobject: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    /* uninitialized in the C */
    let mut defobject: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    adrel = table_open(AttrDefaultRelationId as Oid, RowExclusiveLock);

    /*
     * Flatten expression to string form for storage.
     */
    adbin = nodeToString(expr as *const c_void);

    /*
     * Make the pg_attrdef entry.
     */
    attrdefOid = GetNewOidWithIndex(
        adrel,
        AttrDefaultOidIndexId as Oid,
        Anum_pg_attrdef_oid as AttrNumber,
    );
    values[(Anum_pg_attrdef_oid - 1) as usize] = ObjectIdGetDatum(attrdefOid);
    values[(Anum_pg_attrdef_adrelid - 1) as usize] = ObjectIdGetDatum(RelationGetRelid(rel));
    values[(Anum_pg_attrdef_adnum - 1) as usize] = Int16GetDatum(attnum);
    values[(Anum_pg_attrdef_adbin - 1) as usize] = CStringGetTextDatum(adbin);

    tuple = heap_form_tuple(
        (*adrel).rd_att,
        values.as_ptr(),
        (&raw const nulls).cast::<bool>(),
    );
    CatalogTupleInsert(adrel, tuple);

    defobject.classId = AttrDefaultRelationId as Oid;
    defobject.objectId = attrdefOid;
    defobject.objectSubId = 0;

    table_close(adrel, RowExclusiveLock);

    /* now can free some of the stuff allocated above */
    pfree(DatumGetPointer(
        values[(Anum_pg_attrdef_adbin - 1) as usize],
    ));
    heap_freetuple(tuple);
    pfree(adbin as *mut c_void);

    /*
     * Update the pg_attribute entry for the column to show that a default
     * exists.
     */
    attrrel = table_open(AttributeRelationId as Oid, RowExclusiveLock);
    atttup = SearchSysCacheCopy2(
        ATTNUM,
        ObjectIdGetDatum(RelationGetRelid(rel)),
        Int16GetDatum(attnum),
    );
    if !HeapTupleIsValid(atttup) {
        /* the AttrNumber is promoted to int for %d */
        elog!(
            ERROR,
            "cache lookup failed for attribute %d of relation %u",
            attnum as c_int,
            RelationGetRelid(rel)
        );
    }
    attStruct = GETSTRUCT(atttup) as Form_pg_attribute;
    attgenerated = (*attStruct).attgenerated;

    valuesAtt[(Anum_pg_attribute_atthasdef - 1) as usize] = BoolGetDatum(true);
    replacesAtt[(Anum_pg_attribute_atthasdef - 1) as usize] = true;

    atttup = heap_modify_tuple(
        atttup,
        RelationGetDescr(attrrel),
        valuesAtt.as_ptr(),
        nullsAtt.as_ptr(),
        replacesAtt.as_ptr(),
    );

    CatalogTupleUpdate(attrrel, &raw const (*atttup).t_self, atttup);

    table_close(attrrel, RowExclusiveLock);
    heap_freetuple(atttup);

    /*
     * Make a dependency so that the pg_attrdef entry goes away if the column
     * (or whole table) is deleted.  In the case of a generated column, make
     * it an internal dependency to prevent the default expression from being
     * deleted separately.
     */
    colobject.classId = RelationRelationId as Oid;
    colobject.objectId = RelationGetRelid(rel);
    colobject.objectSubId = attnum as int32;

    recordDependencyOn(
        &raw const defobject,
        &raw const colobject,
        if attgenerated != 0 {
            DEPENDENCY_INTERNAL
        } else {
            DEPENDENCY_AUTO
        },
    );

    /*
     * Record dependencies on objects used in the expression, too.
     */
    recordDependencyOnSingleRelExpr(
        &raw const defobject,
        expr,
        RelationGetRelid(rel),
        DEPENDENCY_NORMAL,
        DEPENDENCY_NORMAL,
        false,
    );

    /*
     * Post creation hook for attribute defaults.
     *
     * XXX. ALTER TABLE ALTER COLUMN SET/DROP DEFAULT is implemented with a
     * couple of deletion/creation of the attribute's default entry, so the
     * callee should check existence of an older version of this entry if it
     * needs to distinguish.
     */
    InvokeObjectPostCreateHookArg(
        AttrDefaultRelationId as Oid,
        RelationGetRelid(rel),
        attnum as c_int,
        is_internal,
    );

    attrdefOid
}

/*
 *		RemoveAttrDefault
 *
 * If the specified relation/attribute has a default, remove it.
 * (If no default, raise error if complain is true, else return quietly.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemoveAttrDefault(
    relid: Oid,
    attnum: AttrNumber,
    behavior: DropBehavior,
    complain: bool,
    internal: bool,
) {
    pg_func!(RemoveAttrDefault);

    let attrdef_rel: Relation;
    let mut scankeys = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let scan: SysScanDesc;
    let mut tuple: HeapTuple;
    let mut found: bool = false;

    attrdef_rel = table_open(AttrDefaultRelationId as Oid, RowExclusiveLock);

    ScanKeyInit(
        scankeys.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_attrdef_adrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(relid),
    );
    ScanKeyInit(
        scankeys.as_mut_ptr().cast::<ScanKeyData>().add(1),
        Anum_pg_attrdef_adnum as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_INT2EQ as RegProcedure,
        Int16GetDatum(attnum),
    );

    scan = systable_beginscan(
        attrdef_rel,
        AttrDefaultIndexId as Oid,
        true,
        null_mut(),
        2,
        scankeys.as_mut_ptr().cast::<ScanKeyData>(),
    );

    /* There should be at most one matching tuple, but we loop anyway */
    loop {
        tuple = systable_getnext(scan);
        if !HeapTupleIsValid(tuple) {
            break;
        }
        /* uninitialized in the C */
        let mut object: ObjectAddress = ObjectAddress {
            classId: 0,
            objectId: 0,
            objectSubId: 0,
        };
        let attrtuple: Form_pg_attrdef = GETSTRUCT(tuple) as Form_pg_attrdef;

        object.classId = AttrDefaultRelationId as Oid;
        object.objectId = (*attrtuple).oid;
        object.objectSubId = 0;

        performDeletion(
            &raw const object,
            behavior,
            if internal {
                PERFORM_DELETION_INTERNAL
            } else {
                0
            },
        );

        found = true;
    }

    systable_endscan(scan);
    table_close(attrdef_rel, RowExclusiveLock);

    if complain && !found {
        /* the AttrNumber is promoted to int for %d */
        elog!(
            ERROR,
            "could not find attrdef tuple for relation %u attnum %d",
            relid,
            attnum as c_int
        );
    }
}

/*
 *		RemoveAttrDefaultById
 *
 * Remove a pg_attrdef entry specified by OID.  This is the guts of
 * attribute-default removal.  Note it should be called via performDeletion,
 * not directly.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemoveAttrDefaultById(attrdefId: Oid) {
    pg_func!(RemoveAttrDefaultById);

    let attrdef_rel: Relation;
    let attr_rel: Relation;
    let myrel: Relation;
    let mut scankeys = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let scan: SysScanDesc;
    let mut tuple: HeapTuple;
    let myrelid: Oid;
    let myattnum: AttrNumber;

    /* Grab an appropriate lock on the pg_attrdef relation */
    attrdef_rel = table_open(AttrDefaultRelationId as Oid, RowExclusiveLock);

    /* Find the pg_attrdef tuple */
    ScanKeyInit(
        scankeys.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_attrdef_oid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(attrdefId),
    );

    scan = systable_beginscan(
        attrdef_rel,
        AttrDefaultOidIndexId as Oid,
        true,
        null_mut(),
        1,
        scankeys.as_mut_ptr().cast::<ScanKeyData>(),
    );

    tuple = systable_getnext(scan);
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "could not find tuple for attrdef %u", attrdefId);
    }

    myrelid = (*(GETSTRUCT(tuple) as Form_pg_attrdef)).adrelid;
    myattnum = (*(GETSTRUCT(tuple) as Form_pg_attrdef)).adnum;

    /* Get an exclusive lock on the relation owning the attribute */
    myrel = relation_open(myrelid, AccessExclusiveLock);

    /* Now we can delete the pg_attrdef row */
    CatalogTupleDelete(attrdef_rel, &raw const (*tuple).t_self);

    systable_endscan(scan);

    table_close(attrdef_rel, RowExclusiveLock);

    /* Fix the pg_attribute row */
    attr_rel = table_open(AttributeRelationId as Oid, RowExclusiveLock);

    tuple = SearchSysCacheCopy2(ATTNUM, ObjectIdGetDatum(myrelid), Int16GetDatum(myattnum));
    if !HeapTupleIsValid(tuple) {
        /* shouldn't happen */
        /* the AttrNumber is promoted to int for %d */
        elog!(
            ERROR,
            "cache lookup failed for attribute %d of relation %u",
            myattnum as c_int,
            myrelid
        );
    }

    (*(GETSTRUCT(tuple) as Form_pg_attribute)).atthasdef = false;

    CatalogTupleUpdate(attr_rel, &raw const (*tuple).t_self, tuple);

    /*
     * Our update of the pg_attribute row will force a relcache rebuild, so
     * there's nothing else to do here.
     */
    table_close(attr_rel, RowExclusiveLock);

    /* Keep lock on attribute's rel until end of xact */
    relation_close(myrel, NoLock);
}

/*
 * Get the pg_attrdef OID of the default expression for a column
 * identified by relation OID and column number.
 *
 * Returns InvalidOid if there is no such pg_attrdef entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetAttrDefaultOid(relid: Oid, attnum: AttrNumber) -> Oid {
    let mut result: Oid = InvalidOid;
    let attrdef: Relation;
    let mut keys = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let scan: SysScanDesc;
    let tup: HeapTuple;

    attrdef = table_open(AttrDefaultRelationId as Oid, AccessShareLock);
    ScanKeyInit(
        keys.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_attrdef_adrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(relid),
    );
    ScanKeyInit(
        keys.as_mut_ptr().cast::<ScanKeyData>().add(1),
        Anum_pg_attrdef_adnum as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_INT2EQ as RegProcedure,
        Int16GetDatum(attnum),
    );
    scan = systable_beginscan(
        attrdef,
        AttrDefaultIndexId as Oid,
        true,
        null_mut(),
        2,
        keys.as_mut_ptr().cast::<ScanKeyData>(),
    );

    tup = systable_getnext(scan);
    if HeapTupleIsValid(tup) {
        let atdform: Form_pg_attrdef = GETSTRUCT(tup) as Form_pg_attrdef;

        result = (*atdform).oid;
    }

    systable_endscan(scan);
    table_close(attrdef, AccessShareLock);

    result
}

/*
 * Given a pg_attrdef OID, return the relation OID and column number of
 * the owning column (represented as an ObjectAddress for convenience).
 *
 * Returns InvalidObjectAddress if there is no such pg_attrdef entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetAttrDefaultColumnAddress(attrdefoid: Oid) -> ObjectAddress {
    let mut result: ObjectAddress = InvalidObjectAddress;
    let attrdef: Relation;
    let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let scan: SysScanDesc;
    let tup: HeapTuple;

    attrdef = table_open(AttrDefaultRelationId as Oid, AccessShareLock);
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_attrdef_oid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(attrdefoid),
    );
    scan = systable_beginscan(
        attrdef,
        AttrDefaultOidIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    tup = systable_getnext(scan);
    if HeapTupleIsValid(tup) {
        let atdform: Form_pg_attrdef = GETSTRUCT(tup) as Form_pg_attrdef;

        result.classId = RelationRelationId as Oid;
        result.objectId = (*atdform).adrelid;
        result.objectSubId = (*atdform).adnum as int32;
    }

    systable_endscan(scan);
    table_close(attrdef, AccessShareLock);

    result
}
