/*-------------------------------------------------------------------------
 *
 * pg_conversion.rs
 *	  routines to support manipulation of the pg_conversion relation
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/catalog/pg_conversion.rs
 *
 * Ported from pg_conversion.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::mem::MaybeUninit;

use pg_sys::*;

pg_check_decl!(ConversionCreate(_, _, _, _, _, _, _));
pg_check_decl!(FindDefaultConversion(_, _, _));

/*
 * ConversionCreate
 *
 * Add a new tuple to pg_conversion.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ConversionCreate(
    conname: *const c_char,
    connamespace: Oid,
    conowner: Oid,
    conforencoding: int32,
    contoencoding: int32,
    conproc: Oid,
    def: bool,
) -> ObjectAddress {
    pg_func!(ConversionCreate);

    let mut i: c_int;
    let rel: Relation;
    let tupDesc: TupleDesc;
    let tup: HeapTuple;
    let oid: Oid;
    let mut nulls: [bool; Natts_pg_conversion as usize] = [false; Natts_pg_conversion as usize];
    let mut values: [Datum; Natts_pg_conversion as usize] = [0; Natts_pg_conversion as usize];
    let mut cname = MaybeUninit::<NameData>::uninit();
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

    /* sanity checks */
    if conname.is_null() {
        elog!(ERROR, "no conversion name supplied");
    }

    /* make sure there is no existing conversion of same name */
    if SearchSysCacheExists2(
        CONNAMENSP,
        PointerGetDatum(conname),
        ObjectIdGetDatum(connamespace),
    ) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!("conversion \"%s\" already exists", conname)
        );
    }

    if def {
        /*
         * make sure there is no existing default <for encoding><to encoding>
         * pair in this name space
         */
        if FindDefaultConversion(connamespace, conforencoding, contoencoding) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!(
                    "default conversion for %s to %s already exists",
                    pg_encoding_to_char(conforencoding),
                    pg_encoding_to_char(contoencoding)
                )
            );
        }
    }

    /* open pg_conversion */
    rel = table_open(ConversionRelationId as Oid, RowExclusiveLock);
    tupDesc = (*rel).rd_att;

    /* initialize nulls and values */
    i = 0;
    while i < Natts_pg_conversion {
        nulls[i as usize] = false;
        values[i as usize] = 0 as Datum;
        i += 1;
    }

    /* form a tuple */
    namestrcpy(cname.as_mut_ptr(), conname);
    oid = GetNewOidWithIndex(
        rel,
        ConversionOidIndexId as Oid,
        Anum_pg_conversion_oid as AttrNumber,
    );
    values[(Anum_pg_conversion_oid - 1) as usize] = ObjectIdGetDatum(oid);
    values[(Anum_pg_conversion_conname - 1) as usize] = NameGetDatum(cname.as_ptr());
    values[(Anum_pg_conversion_connamespace - 1) as usize] = ObjectIdGetDatum(connamespace);
    values[(Anum_pg_conversion_conowner - 1) as usize] = ObjectIdGetDatum(conowner);
    values[(Anum_pg_conversion_conforencoding - 1) as usize] = Int32GetDatum(conforencoding);
    values[(Anum_pg_conversion_contoencoding - 1) as usize] = Int32GetDatum(contoencoding);
    values[(Anum_pg_conversion_conproc - 1) as usize] = ObjectIdGetDatum(conproc);
    values[(Anum_pg_conversion_condefault - 1) as usize] = BoolGetDatum(def);

    tup = heap_form_tuple(tupDesc, values.as_ptr(), nulls.as_ptr());

    /* insert a new tuple */
    CatalogTupleInsert(rel, tup);

    myself.classId = ConversionRelationId as Oid;
    myself.objectId = oid;
    myself.objectSubId = 0;

    /* create dependency on conversion procedure */
    referenced.classId = ProcedureRelationId as Oid;
    referenced.objectId = conproc;
    referenced.objectSubId = 0;
    recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_NORMAL);

    /* create dependency on namespace */
    referenced.classId = NamespaceRelationId as Oid;
    referenced.objectId = connamespace;
    referenced.objectSubId = 0;
    recordDependencyOn(&raw const myself, &raw const referenced, DEPENDENCY_NORMAL);

    /* create dependency on owner */
    recordDependencyOnOwner(ConversionRelationId as Oid, oid, conowner);

    /* dependency on extension */
    recordDependencyOnCurrentExtension(&raw const myself, false);

    /* Post creation hook for new conversion */
    InvokeObjectPostCreateHook(ConversionRelationId as Oid, oid, 0);

    heap_freetuple(tup);
    table_close(rel, RowExclusiveLock);

    myself
}

/*
 * FindDefaultConversion
 *
 * Find "default" conversion proc by for_encoding and to_encoding in the
 * given namespace.
 *
 * If found, returns the procedure's oid, otherwise InvalidOid.  Note that
 * you get the procedure's OID not the conversion's OID!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FindDefaultConversion(
    name_space: Oid,
    for_encoding: int32,
    to_encoding: int32,
) -> Oid {
    let catlist: *mut CatCList;
    let mut tuple: HeapTuple;
    let mut body: Form_pg_conversion;
    let mut proc: Oid = InvalidOid;
    let mut i: c_int;

    catlist = SearchSysCacheList3(
        CONDEFAULT,
        ObjectIdGetDatum(name_space),
        Int32GetDatum(for_encoding),
        Int32GetDatum(to_encoding),
    );

    i = 0;
    while i < (*catlist).n_members {
        /* &catlist->members[i]->tuple, through the flexible array member */
        tuple = &raw mut (**(&raw mut (*catlist).members)
            .cast::<*mut CatCTup>()
            .offset(i as isize))
        .tuple;
        body = GETSTRUCT(tuple) as Form_pg_conversion;
        if (*body).condefault {
            proc = (*body).conproc;
            break;
        }
        i += 1;
    }
    ReleaseSysCacheList(catlist);
    proc
}
