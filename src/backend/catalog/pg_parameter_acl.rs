/*-------------------------------------------------------------------------
 *
 * pg_parameter_acl.rs
 *	  routines to support manipulation of the pg_parameter_acl relation
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/catalog/pg_parameter_acl.rs
 *
 * Ported from pg_parameter_acl.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_void};

use pg_sys::*;

pg_check_decl!(ParameterAclLookup(_, _));
pg_check_decl!(ParameterAclCreate(_));

/*
 * ParameterAclLookup - Given a configuration parameter name,
 * look up the associated configuration parameter ACL's OID.
 *
 * If missing_ok is false, throw an error if ACL entry not found.  If
 * true, just return InvalidOid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ParameterAclLookup(parameter: *const c_char, missing_ok: bool) -> Oid {
    pg_func!(ParameterAclLookup);

    let oid: Oid;
    let parname: *mut c_char;

    /* Convert name to the form it should have in pg_parameter_acl... */
    parname = convert_GUC_name_for_parameter_acl(parameter);

    /* ... and look it up */
    oid = GetSysCacheOid1(
        PARAMETERACLNAME,
        Anum_pg_parameter_acl_oid as AttrNumber,
        PointerGetDatum(cstring_to_text(parname)),
    );

    if !OidIsValid(oid) && !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("parameter ACL \"%s\" does not exist", parameter)
        );
    }

    pfree(parname as *mut c_void);

    oid
}

/*
 * ParameterAclCreate
 *
 * Add a new tuple to pg_parameter_acl.
 *
 * parameter: the parameter name to create an entry for.
 * Caller should have verified that there's no such entry already.
 *
 * Returns the new entry's OID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ParameterAclCreate(parameter: *const c_char) -> Oid {
    let parameterId: Oid;
    let parname: *mut c_char;
    let rel: Relation;
    let tupDesc: TupleDesc;
    let tuple: HeapTuple;
    let mut values: [Datum; Natts_pg_parameter_acl as usize] = [0; Natts_pg_parameter_acl as usize];
    let mut nulls: [bool; Natts_pg_parameter_acl as usize] =
        [false; Natts_pg_parameter_acl as usize];

    /*
     * To prevent cluttering pg_parameter_acl with useless entries, insist
     * that the name be valid.
     */
    check_GUC_name_for_parameter_acl(parameter);

    /* Convert name to the form it should have in pg_parameter_acl. */
    parname = convert_GUC_name_for_parameter_acl(parameter);

    /*
     * Create and insert a new record containing a null ACL.
     *
     * We don't take a strong enough lock to prevent concurrent insertions,
     * relying instead on the unique index.
     */
    rel = table_open(ParameterAclRelationId as Oid, RowExclusiveLock);
    tupDesc = RelationGetDescr(rel);
    parameterId = GetNewOidWithIndex(
        rel,
        ParameterAclOidIndexId as Oid,
        Anum_pg_parameter_acl_oid as AttrNumber,
    );
    values[(Anum_pg_parameter_acl_oid - 1) as usize] = ObjectIdGetDatum(parameterId);
    values[(Anum_pg_parameter_acl_parname - 1) as usize] =
        PointerGetDatum(cstring_to_text(parname));
    nulls[(Anum_pg_parameter_acl_paracl - 1) as usize] = true;
    tuple = heap_form_tuple(tupDesc, values.as_ptr(), nulls.as_ptr());
    CatalogTupleInsert(rel, tuple);

    /* Close pg_parameter_acl, but keep lock till commit. */
    heap_freetuple(tuple);
    table_close(rel, NoLock);

    parameterId
}
