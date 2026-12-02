/*-------------------------------------------------------------------------
 *
 * comment.rs
 *
 * PostgreSQL object comments utility code.
 *
 * Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/commands/comment.rs
 *
 * Ported from comment.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::mem::MaybeUninit;
use core::ptr::null_mut;

use pg_sys::libc::strlen;
use pg_sys::*;

pg_check_decl!(CommentObject(_));
pg_check_decl!(CreateComments(_, _, _, _));
pg_check_decl!(CreateSharedComments(_, _, _));
pg_check_decl!(DeleteComments(_, _, _));
pg_check_decl!(DeleteSharedComments(_, _));
pg_check_decl!(GetComment(_, _, _));

/*
 * CommentObject --
 *
 * This routine is used to add the associated comment into
 * pg_description for the object specified by the given SQL command.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CommentObject(stmt: *mut CommentStmt) -> ObjectAddress {
    pg_func!(CommentObject);

    /* uninitialized in the C; filled in by the callee */
    let mut relation: Relation = null_mut();
    let mut address: ObjectAddress = InvalidObjectAddress;
    let missing_ok: bool;

    /*
     * When loading a dump, we may see a COMMENT ON DATABASE for the old name
     * of the database.  Erroring out would prevent pg_restore from completing
     * (which is really pg_restore's fault, but for now we will work around
     * the problem here).  Consensus is that the best fix is to treat wrong
     * database name as a WARNING not an ERROR; hence, the following special
     * case.
     */
    if (*stmt).objtype == OBJECT_DATABASE {
        let database: *mut c_char = strVal((*stmt).object);

        if !OidIsValid(get_database_oid(database, true)) {
            ereport!(
                WARNING,
                errcode(ERRCODE_UNDEFINED_DATABASE),
                errmsg!("database \"%s\" does not exist", database)
            );
            return address;
        }
    }

    /*
     * During binary upgrade, allow nonexistent large objects so that we don't
     * have to create them during schema restoration.  pg_upgrade will
     * transfer the contents of pg_largeobject_metadata via COPY or by
     * copying/linking its files from the old cluster later on.
     */
    missing_ok = IsBinaryUpgrade && (*stmt).objtype == OBJECT_LARGEOBJECT;

    /*
     * Translate the parser representation that identifies this object into an
     * ObjectAddress.  get_object_address() will throw an error if the object
     * does not exist, and will also acquire a lock on the target to guard
     * against concurrent DROP operations.
     */
    address = get_object_address(
        (*stmt).objtype,
        (*stmt).object,
        &raw mut relation,
        ShareUpdateExclusiveLock,
        missing_ok,
    );

    /* Require ownership of the target object. */
    check_object_ownership(
        GetUserId(),
        (*stmt).objtype,
        address,
        (*stmt).object,
        relation,
    );

    /* Perform other integrity checks as needed. */
    #[allow(clippy::single_match)] /* the C's switch statement, kept as it is */
    match (*stmt).objtype {
        OBJECT_COLUMN => {
            /*
             * Allow comments only on columns of tables, views, materialized
             * views, composite types, and foreign tables (which are the only
             * relkinds for which pg_dump will dump per-column comments).  In
             * particular we wish to disallow comments on index columns,
             * because the naming of an index's columns may change across PG
             * versions, so dumping per-column comments could create reload
             * failures.
             */
            if (*(*relation).rd_rel).relkind != RELKIND_RELATION as c_char
                && (*(*relation).rd_rel).relkind != RELKIND_VIEW as c_char
                && (*(*relation).rd_rel).relkind != RELKIND_MATVIEW as c_char
                && (*(*relation).rd_rel).relkind != RELKIND_COMPOSITE_TYPE as c_char
                && (*(*relation).rd_rel).relkind != RELKIND_FOREIGN_TABLE as c_char
                && (*(*relation).rd_rel).relkind != RELKIND_PARTITIONED_TABLE as c_char
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_WRONG_OBJECT_TYPE),
                    errmsg!(
                        "cannot set comment on relation \"%s\"",
                        RelationGetRelationName(relation)
                    ),
                    errdetail_relkind_not_supported((*(*relation).rd_rel).relkind)
                );
            }
        }
        _ => {}
    }

    /*
     * Databases, tablespaces, and roles are cluster-wide objects, so any
     * comments on those objects are recorded in the shared pg_shdescription
     * catalog.  Comments on all other objects are recorded in pg_description.
     */
    if (*stmt).objtype == OBJECT_DATABASE
        || (*stmt).objtype == OBJECT_TABLESPACE
        || (*stmt).objtype == OBJECT_ROLE
    {
        CreateSharedComments(address.objectId, address.classId, (*stmt).comment);
    } else {
        CreateComments(
            address.objectId,
            address.classId,
            address.objectSubId,
            (*stmt).comment,
        );
    }

    /*
     * If get_object_address() opened the relation for us, we close it to keep
     * the reference count correct - but we retain any locks acquired by
     * get_object_address() until commit time, to guard against concurrent
     * activity.
     */
    if !relation.is_null() {
        relation_close(relation, NoLock);
    }

    address
}

/*
 * CreateComments --
 *
 * Create a comment for the specified object descriptor.  Inserts a new
 * pg_description tuple, or replaces an existing one with the same key.
 *
 * If the comment given is null or an empty string, instead delete any
 * existing comment for the specified key.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateComments(
    oid: Oid,
    classoid: Oid,
    subid: int32,
    mut comment: *const c_char,
) {
    let description: Relation;
    let mut skey = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let sd: SysScanDesc;
    let oldtuple: HeapTuple;
    let mut newtuple: HeapTuple = null_mut();
    /* uninitialized in the C */
    let mut values: [Datum; Natts_pg_description as usize] = [0; Natts_pg_description as usize];
    /* uninitialized in the C */
    let mut nulls: [bool; Natts_pg_description as usize] = [false; Natts_pg_description as usize];
    /* uninitialized in the C */
    let mut replaces: [bool; Natts_pg_description as usize] =
        [false; Natts_pg_description as usize];
    let mut i: c_int;

    /* Reduce empty-string to NULL case */
    if !comment.is_null() && strlen(comment) == 0 {
        comment = null_mut();
    }

    /* Prepare to form or update a tuple, if necessary */
    if !comment.is_null() {
        i = 0;
        while i < Natts_pg_description {
            nulls[i as usize] = false;
            replaces[i as usize] = true;
            i += 1;
        }
        values[(Anum_pg_description_objoid - 1) as usize] = ObjectIdGetDatum(oid);
        values[(Anum_pg_description_classoid - 1) as usize] = ObjectIdGetDatum(classoid);
        values[(Anum_pg_description_objsubid - 1) as usize] = Int32GetDatum(subid);
        values[(Anum_pg_description_description - 1) as usize] = CStringGetTextDatum(comment);
    }

    /* Use the index to search for a matching old tuple */

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_description_objoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(oid),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_description_classoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(classoid),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(2),
        Anum_pg_description_objsubid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_INT4EQ as RegProcedure,
        Int32GetDatum(subid),
    );

    description = table_open(DescriptionRelationId as Oid, RowExclusiveLock);

    sd = systable_beginscan(
        description,
        DescriptionObjIndexId as Oid,
        true,
        null_mut(),
        3,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    #[allow(clippy::never_loop)] /* the C's while loop ends in a break */
    loop {
        oldtuple = systable_getnext(sd);
        if oldtuple.is_null() {
            break;
        }
        /* Found the old tuple, so delete or update it */

        if comment.is_null() {
            CatalogTupleDelete(description, &raw mut (*oldtuple).t_self);
        } else {
            newtuple = heap_modify_tuple(
                oldtuple,
                RelationGetDescr(description),
                values.as_ptr(),
                nulls.as_ptr(),
                replaces.as_ptr(),
            );
            CatalogTupleUpdate(description, &raw const (*oldtuple).t_self, newtuple);
        }

        break; /* Assume there can be only one match */
    }

    systable_endscan(sd);

    /* If we didn't find an old tuple, insert a new one */

    if newtuple.is_null() && !comment.is_null() {
        newtuple = heap_form_tuple(
            RelationGetDescr(description),
            values.as_ptr(),
            nulls.as_ptr(),
        );
        CatalogTupleInsert(description, newtuple);
    }

    if !newtuple.is_null() {
        heap_freetuple(newtuple);
    }

    /* Done */

    table_close(description, NoLock);
}

/*
 * CreateSharedComments --
 *
 * Create a comment for the specified shared object descriptor.  Inserts a
 * new pg_shdescription tuple, or replaces an existing one with the same key.
 *
 * If the comment given is null or an empty string, instead delete any
 * existing comment for the specified key.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateSharedComments(oid: Oid, classoid: Oid, mut comment: *const c_char) {
    let shdescription: Relation;
    let mut skey = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let sd: SysScanDesc;
    let oldtuple: HeapTuple;
    let mut newtuple: HeapTuple = null_mut();
    /* uninitialized in the C */
    let mut values: [Datum; Natts_pg_shdescription as usize] = [0; Natts_pg_shdescription as usize];
    /* uninitialized in the C */
    let mut nulls: [bool; Natts_pg_shdescription as usize] =
        [false; Natts_pg_shdescription as usize];
    /* uninitialized in the C */
    let mut replaces: [bool; Natts_pg_shdescription as usize] =
        [false; Natts_pg_shdescription as usize];
    let mut i: c_int;

    /* Reduce empty-string to NULL case */
    if !comment.is_null() && strlen(comment) == 0 {
        comment = null_mut();
    }

    /* Prepare to form or update a tuple, if necessary */
    if !comment.is_null() {
        i = 0;
        while i < Natts_pg_shdescription {
            nulls[i as usize] = false;
            replaces[i as usize] = true;
            i += 1;
        }
        values[(Anum_pg_shdescription_objoid - 1) as usize] = ObjectIdGetDatum(oid);
        values[(Anum_pg_shdescription_classoid - 1) as usize] = ObjectIdGetDatum(classoid);
        values[(Anum_pg_shdescription_description - 1) as usize] = CStringGetTextDatum(comment);
    }

    /* Use the index to search for a matching old tuple */

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_shdescription_objoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(oid),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_shdescription_classoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(classoid),
    );

    shdescription = table_open(SharedDescriptionRelationId as Oid, RowExclusiveLock);

    sd = systable_beginscan(
        shdescription,
        SharedDescriptionObjIndexId as Oid,
        true,
        null_mut(),
        2,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    #[allow(clippy::never_loop)] /* the C's while loop ends in a break */
    loop {
        oldtuple = systable_getnext(sd);
        if oldtuple.is_null() {
            break;
        }
        /* Found the old tuple, so delete or update it */

        if comment.is_null() {
            CatalogTupleDelete(shdescription, &raw mut (*oldtuple).t_self);
        } else {
            newtuple = heap_modify_tuple(
                oldtuple,
                RelationGetDescr(shdescription),
                values.as_ptr(),
                nulls.as_ptr(),
                replaces.as_ptr(),
            );
            CatalogTupleUpdate(shdescription, &raw const (*oldtuple).t_self, newtuple);
        }

        break; /* Assume there can be only one match */
    }

    systable_endscan(sd);

    /* If we didn't find an old tuple, insert a new one */

    if newtuple.is_null() && !comment.is_null() {
        newtuple = heap_form_tuple(
            RelationGetDescr(shdescription),
            values.as_ptr(),
            nulls.as_ptr(),
        );
        CatalogTupleInsert(shdescription, newtuple);
    }

    if !newtuple.is_null() {
        heap_freetuple(newtuple);
    }

    /* Done */

    table_close(shdescription, NoLock);
}

/*
 * DeleteComments -- remove comments for an object
 *
 * If subid is nonzero then only comments matching it will be removed.
 * If subid is zero, all comments matching the oid/classoid will be removed
 * (this corresponds to deleting a whole object).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DeleteComments(oid: Oid, classoid: Oid, subid: int32) {
    let description: Relation;
    let mut skey = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let nkeys: c_int;
    let sd: SysScanDesc;
    let mut oldtuple: HeapTuple;

    /* Use the index to search for all matching old tuples */

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_description_objoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(oid),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_description_classoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(classoid),
    );

    if subid != 0 {
        ScanKeyInit(
            skey.as_mut_ptr().cast::<ScanKeyData>().offset(2),
            Anum_pg_description_objsubid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_INT4EQ as RegProcedure,
            Int32GetDatum(subid),
        );
        nkeys = 3;
    } else {
        nkeys = 2;
    }

    description = table_open(DescriptionRelationId as Oid, RowExclusiveLock);

    sd = systable_beginscan(
        description,
        DescriptionObjIndexId as Oid,
        true,
        null_mut(),
        nkeys,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        oldtuple = systable_getnext(sd);
        if oldtuple.is_null() {
            break;
        }
        CatalogTupleDelete(description, &raw mut (*oldtuple).t_self);
    }

    /* Done */

    systable_endscan(sd);
    table_close(description, RowExclusiveLock);
}

/*
 * DeleteSharedComments -- remove comments for a shared object
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DeleteSharedComments(oid: Oid, classoid: Oid) {
    let shdescription: Relation;
    let mut skey = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let sd: SysScanDesc;
    let mut oldtuple: HeapTuple;

    /* Use the index to search for all matching old tuples */

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_shdescription_objoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(oid),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_shdescription_classoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(classoid),
    );

    shdescription = table_open(SharedDescriptionRelationId as Oid, RowExclusiveLock);

    sd = systable_beginscan(
        shdescription,
        SharedDescriptionObjIndexId as Oid,
        true,
        null_mut(),
        2,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        oldtuple = systable_getnext(sd);
        if oldtuple.is_null() {
            break;
        }
        CatalogTupleDelete(shdescription, &raw mut (*oldtuple).t_self);
    }

    /* Done */

    systable_endscan(sd);
    table_close(shdescription, RowExclusiveLock);
}

/*
 * GetComment -- get the comment for an object, or null if not found.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetComment(oid: Oid, classoid: Oid, subid: int32) -> *mut c_char {
    let description: Relation;
    let mut skey = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let sd: SysScanDesc;
    let tupdesc: TupleDesc;
    let tuple: HeapTuple;
    let mut comment: *mut c_char;

    /* Use the index to search for a matching old tuple */

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_description_objoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(oid),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_description_classoid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(classoid),
    );
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(2),
        Anum_pg_description_objsubid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_INT4EQ as RegProcedure,
        Int32GetDatum(subid),
    );

    description = table_open(DescriptionRelationId as Oid, AccessShareLock);
    tupdesc = RelationGetDescr(description);

    sd = systable_beginscan(
        description,
        DescriptionObjIndexId as Oid,
        true,
        null_mut(),
        3,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    comment = null_mut();
    #[allow(clippy::never_loop)] /* the C's while loop ends in a break */
    loop {
        tuple = systable_getnext(sd);
        if tuple.is_null() {
            break;
        }
        let value: Datum;
        /* uninitialized in the C; filled in by the callee */
        let mut isnull: bool = false;

        /* Found the tuple, get description field */
        value = heap_getattr(
            tuple,
            Anum_pg_description_description,
            tupdesc,
            &raw mut isnull,
        );
        if !isnull {
            comment = TextDatumGetCString(value);
        }
        break; /* Assume there can be only one match */
    }

    systable_endscan(sd);

    /* Done */
    table_close(description, AccessShareLock);

    comment
}
