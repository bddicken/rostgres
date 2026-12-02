/*-------------------------------------------------------------------------
 *
 * pg_cast.rs
 *	  routines to support manipulation of the pg_cast relation
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/catalog/pg_cast.rs
 *
 * Ported from pg_cast.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_char;

use pg_sys::*;

pg_check_decl!(CastCreate(_, _, _, _, _, _, _, _));

/*
 * ----------------------------------------------------------------
 *		CastCreate
 *
 * Forms and inserts catalog tuples for a new cast being created.
 * Caller must have already checked privileges, and done consistency
 * checks on the given datatypes and cast function (if applicable).
 *
 * Since we allow binary coercibility of the datatypes to the cast
 * function's input and result, there could be one or two WITHOUT FUNCTION
 * casts that this one depends on.  We don't record that explicitly
 * in pg_cast, but we still need to make dependencies on those casts.
 *
 * 'behavior' indicates the types of the dependencies that the new
 * cast will have on its input and output types, the cast function,
 * and the other casts if any.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn CastCreate(
    sourcetypeid: Oid,
    targettypeid: Oid,
    funcid: Oid,
    incastid: Oid,
    outcastid: Oid,
    castcontext: c_char,
    castmethod: c_char,
    behavior: DependencyType,
) -> ObjectAddress {
    pg_func!(CastCreate);

    let relation: Relation;
    let mut tuple: HeapTuple;
    let castid: Oid;
    let mut values: [Datum; Natts_pg_cast as usize] = [0; Natts_pg_cast as usize];
    let nulls: [bool; Natts_pg_cast as usize] = [false; Natts_pg_cast as usize];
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
    let addrs: *mut ObjectAddresses;

    relation = table_open(CastRelationId as Oid, RowExclusiveLock);

    /*
     * Check for duplicate.  This is just to give a friendly error message,
     * the unique index would catch it anyway (so no need to sweat about race
     * conditions).
     */
    tuple = SearchSysCache2(
        CASTSOURCETARGET,
        ObjectIdGetDatum(sourcetypeid),
        ObjectIdGetDatum(targettypeid),
    );
    if HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!(
                "cast from type %s to type %s already exists",
                format_type_be(sourcetypeid),
                format_type_be(targettypeid)
            )
        );
    }

    /* ready to go */
    castid = GetNewOidWithIndex(
        relation,
        CastOidIndexId as Oid,
        Anum_pg_cast_oid as AttrNumber,
    );
    values[(Anum_pg_cast_oid - 1) as usize] = ObjectIdGetDatum(castid);
    values[(Anum_pg_cast_castsource - 1) as usize] = ObjectIdGetDatum(sourcetypeid);
    values[(Anum_pg_cast_casttarget - 1) as usize] = ObjectIdGetDatum(targettypeid);
    values[(Anum_pg_cast_castfunc - 1) as usize] = ObjectIdGetDatum(funcid);
    values[(Anum_pg_cast_castcontext - 1) as usize] = CharGetDatum(castcontext);
    values[(Anum_pg_cast_castmethod - 1) as usize] = CharGetDatum(castmethod);

    tuple = heap_form_tuple(RelationGetDescr(relation), values.as_ptr(), nulls.as_ptr());

    CatalogTupleInsert(relation, tuple);

    addrs = new_object_addresses();

    /* make dependency entries */
    ObjectAddressSet(&raw mut myself, CastRelationId as Oid, castid);

    /* dependency on source type */
    ObjectAddressSet(&raw mut referenced, TypeRelationId as Oid, sourcetypeid);
    add_exact_object_address(&raw const referenced, addrs);

    /* dependency on target type */
    ObjectAddressSet(&raw mut referenced, TypeRelationId as Oid, targettypeid);
    add_exact_object_address(&raw const referenced, addrs);

    /* dependency on function */
    if OidIsValid(funcid) {
        ObjectAddressSet(&raw mut referenced, ProcedureRelationId as Oid, funcid);
        add_exact_object_address(&raw const referenced, addrs);
    }

    /* dependencies on casts required for function */
    if OidIsValid(incastid) {
        ObjectAddressSet(&raw mut referenced, CastRelationId as Oid, incastid);
        add_exact_object_address(&raw const referenced, addrs);
    }
    if OidIsValid(outcastid) {
        ObjectAddressSet(&raw mut referenced, CastRelationId as Oid, outcastid);
        add_exact_object_address(&raw const referenced, addrs);
    }

    record_object_address_dependencies(&raw const myself, addrs, behavior);
    free_object_addresses(addrs);

    /* dependency on extension */
    recordDependencyOnCurrentExtension(&raw const myself, false);

    /* Post creation hook for new cast */
    InvokeObjectPostCreateHook(CastRelationId as Oid, castid, 0);

    heap_freetuple(tuple);

    table_close(relation, RowExclusiveLock);

    myself
}
