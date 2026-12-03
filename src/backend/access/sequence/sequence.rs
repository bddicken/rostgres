/*-------------------------------------------------------------------------
 *
 * sequence.rs
 *	  Generic routines for sequence-related code.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/sequence/sequence.rs
 *
 * Ported from sequence.c.
 *
 *
 * NOTES
 *	  This file contains sequence_ routines that implement access to sequences
 *	  (in contrast to other relation types like indexes).
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_char;

use pg_sys::*;

pg_check_decl!(sequence_open(_, _));
pg_check_decl!(sequence_close(_, _));

/* ----------------
 *		sequence_open - open a sequence relation by relation OID
 *
 *		This is essentially relation_open plus check that the relation
 *		is a sequence.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sequence_open(relationId: Oid, lockmode: LOCKMODE) -> Relation {
    let r: Relation;

    r = relation_open(relationId, lockmode);

    validate_relation_as_sequence(r);

    r
}

/* ----------------
 *		sequence_close - close a sequence
 *
 *		If lockmode is not "NoLock", we then release the specified lock.
 *
 *		Note that it is often sensible to hold a lock beyond relation_close;
 *		in that case, the lock is released automatically at xact end.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sequence_close(relation: Relation, lockmode: LOCKMODE) {
    relation_close(relation, lockmode);
}

/* ----------------
 *		validate_relation_as_sequence
 *
 *		Make sure relkind is a sequence.
 * ----------------
 */
unsafe fn validate_relation_as_sequence(r: Relation) {
    pg_func!(validate_relation_as_sequence);

    if (*(*r).rd_rel).relkind != RELKIND_SEQUENCE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("\"%s\" is not a sequence", RelationGetRelationName(r))
        );
    }
}
