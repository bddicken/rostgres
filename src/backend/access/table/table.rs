/*-------------------------------------------------------------------------
 *
 * table.rs
 *	  Generic routines for table related code.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/table/table.rs
 *
 * Ported from table.c.
 *
 *
 * NOTES
 *	  This file contains table_ routines that implement access to tables (in
 *	  contrast to other relation types like indexes) that are independent of
 *	  individual table access methods.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_char;

use pg_sys::*;

pg_check_decl!(table_open(_, _));
pg_check_decl!(try_table_open(_, _));
pg_check_decl!(table_openrv(_, _));
pg_check_decl!(table_openrv_extended(_, _, _));
pg_check_decl!(table_close(_, _));

/* ----------------
 *		table_open - open a table relation by relation OID
 *
 *		This is essentially relation_open plus check that the relation
 *		is not an index nor a composite type.  (The caller should also
 *		check that it's not a view or foreign table before assuming it has
 *		storage.)
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn table_open(relationId: Oid, lockmode: LOCKMODE) -> Relation {
    let r: Relation;

    r = relation_open(relationId, lockmode);

    validate_relation_as_table(r);

    r
}

/* ----------------
 *		try_table_open - open a table relation by relation OID
 *
 *		Same as table_open, except return NULL instead of failing
 *		if the relation does not exist.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn try_table_open(relationId: Oid, lockmode: LOCKMODE) -> Relation {
    let r: Relation;

    r = try_relation_open(relationId, lockmode);

    /* leave if table does not exist */
    if r.is_null() {
        return core::ptr::null_mut();
    }

    validate_relation_as_table(r);

    r
}

/* ----------------
 *		table_openrv - open a table relation specified
 *		by a RangeVar node
 *
 *		As above, but relation is specified by a RangeVar.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn table_openrv(relation: *const RangeVar, lockmode: LOCKMODE) -> Relation {
    let r: Relation;

    r = relation_openrv(relation, lockmode);

    validate_relation_as_table(r);

    r
}

/* ----------------
 *		table_openrv_extended - open a table relation specified
 *		by a RangeVar node
 *
 *		As above, but optionally return NULL instead of failing for
 *		relation-not-found.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn table_openrv_extended(
    relation: *const RangeVar,
    lockmode: LOCKMODE,
    missing_ok: bool,
) -> Relation {
    let r: Relation;

    r = relation_openrv_extended(relation, lockmode, missing_ok);

    if !r.is_null() {
        validate_relation_as_table(r);
    }

    r
}

/* ----------------
 *		table_close - close a table
 *
 *		If lockmode is not "NoLock", we then release the specified lock.
 *
 *		Note that it is often sensible to hold a lock beyond relation_close;
 *		in that case, the lock is released automatically at xact end.
 *		----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn table_close(relation: Relation, lockmode: LOCKMODE) {
    relation_close(relation, lockmode);
}

/* ----------------
 *		validate_relation_as_table
 *
 *		Make sure relkind is table-like, that is, something that could be read
 *		from or written to directly in a query.
 * ----------------
 */
unsafe fn validate_relation_as_table(r: Relation) {
    pg_func!(validate_relation_as_table);

    if (*(*r).rd_rel).relkind != RELKIND_RELATION as c_char
        && (*(*r).rd_rel).relkind != RELKIND_SEQUENCE as c_char
        && (*(*r).rd_rel).relkind != RELKIND_TOASTVALUE as c_char
        && (*(*r).rd_rel).relkind != RELKIND_VIEW as c_char
        && (*(*r).rd_rel).relkind != RELKIND_MATVIEW as c_char
        && (*(*r).rd_rel).relkind != RELKIND_FOREIGN_TABLE as c_char
        && (*(*r).rd_rel).relkind != RELKIND_PARTITIONED_TABLE as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("cannot open relation \"%s\"", RelationGetRelationName(r)),
            errdetail_relkind_not_supported((*(*r).rd_rel).relkind)
        );
    }
}
