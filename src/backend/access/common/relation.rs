/*-------------------------------------------------------------------------
 *
 * relation.rs
 *	  Generic relation related routines.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/common/relation.rs
 *
 * NOTES
 *	  This file contains relation_ routines that implement access to relations
 *	  (tables, indexes, etc). Support that's specific to subtypes of relations
 *	  should go into their respective files, not here.
 *
 * Ported from relation.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(relation_open(_, _));
pg_check_decl!(try_relation_open(_, _));
pg_check_decl!(relation_openrv(_, _));
pg_check_decl!(relation_openrv_extended(_, _, _));
pg_check_decl!(relation_close(_, _));

/* ----------------
 *		relation_open - open any relation by relation OID
 *
 *		If lockmode is not "NoLock", the specified kind of lock is
 *		obtained on the relation.  (Generally, NoLock should only be
 *		used if the caller knows it has some appropriate lock on the
 *		relation already.)
 *
 *		An error is raised if the relation does not exist.
 *
 *		NB: a "relation" is anything with a pg_class entry.  The caller is
 *		expected to check whether the relkind is something it can handle.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn relation_open(relationId: Oid, lockmode: LOCKMODE) -> Relation {
    pg_func!(relation_open);
    let r: Relation;

    Assert!(lockmode >= NoLock && lockmode < MAX_LOCKMODES);

    /* Get the lock before trying to open the relcache entry */
    if lockmode != NoLock {
        LockRelationOid(relationId, lockmode);
    }

    /* The relcache does all the real work... */
    r = RelationIdGetRelation(relationId);

    if !RelationIsValid(r) {
        elog!(ERROR, "could not open relation with OID %u", relationId);
    }

    /*
     * If we didn't get the lock ourselves, assert that caller holds one,
     * except in bootstrap mode where no locks are used.
     */
    Assert!(
        lockmode != NoLock
            || IsBootstrapProcessingMode()
            || CheckRelationLockedByMe(r, AccessShareLock, true)
    );

    /* Make note that we've accessed a temporary relation */
    if RelationUsesLocalBuffers(r) {
        /* int |= unsigned int: computed in unsigned int, stored back as int */
        MyXactFlags = (MyXactFlags as c_uint | XACT_FLAGS_ACCESSEDTEMPNAMESPACE) as c_int;
    }

    pgstat_init_relation(r);

    r
}

/* ----------------
 *		try_relation_open - open any relation by relation OID
 *
 *		Same as relation_open, except return NULL instead of failing
 *		if the relation does not exist.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn try_relation_open(relationId: Oid, lockmode: LOCKMODE) -> Relation {
    pg_func!(try_relation_open);
    let r: Relation;

    Assert!(lockmode >= NoLock && lockmode < MAX_LOCKMODES);

    /* Get the lock first */
    if lockmode != NoLock {
        LockRelationOid(relationId, lockmode);
    }

    /*
     * Now that we have the lock, probe to see if the relation really exists
     * or not.
     */
    if !SearchSysCacheExists1(RELOID, ObjectIdGetDatum(relationId)) {
        /* Release useless lock */
        if lockmode != NoLock {
            UnlockRelationOid(relationId, lockmode);
        }

        return null_mut();
    }

    /* Should be safe to do a relcache load */
    r = RelationIdGetRelation(relationId);

    if !RelationIsValid(r) {
        elog!(ERROR, "could not open relation with OID %u", relationId);
    }

    /* If we didn't get the lock ourselves, assert that caller holds one */
    Assert!(lockmode != NoLock || CheckRelationLockedByMe(r, AccessShareLock, true));

    /* Make note that we've accessed a temporary relation */
    if RelationUsesLocalBuffers(r) {
        /* int |= unsigned int: computed in unsigned int, stored back as int */
        MyXactFlags = (MyXactFlags as c_uint | XACT_FLAGS_ACCESSEDTEMPNAMESPACE) as c_int;
    }

    pgstat_init_relation(r);

    r
}

/* ----------------
 *		relation_openrv - open any relation specified by a RangeVar
 *
 *		Same as relation_open, but the relation is specified by a RangeVar.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn relation_openrv(
    relation: *const RangeVar,
    lockmode: LOCKMODE,
) -> Relation {
    let relOid: Oid;

    /*
     * Check for shared-cache-inval messages before trying to open the
     * relation.  This is needed even if we already hold a lock on the
     * relation, because GRANT/REVOKE are executed without taking any lock on
     * the target relation, and we want to be sure we see current ACL
     * information.  We can skip this if asked for NoLock, on the assumption
     * that such a call is not the first one in the current command, and so we
     * should be reasonably up-to-date already.  (XXX this all could stand to
     * be redesigned, but for the moment we'll keep doing this like it's been
     * done historically.)
     */
    if lockmode != NoLock {
        AcceptInvalidationMessages();
    }

    /* Look up and lock the appropriate relation using namespace search */
    relOid = RangeVarGetRelid(relation, lockmode, false);

    /* Let relation_open do the rest */
    relation_open(relOid, NoLock)
}

/* ----------------
 *		relation_openrv_extended - open any relation specified by a RangeVar
 *
 *		Same as relation_openrv, but with an additional missing_ok argument
 *		allowing a NULL return rather than an error if the relation is not
 *		found.  (Note that some other causes, such as permissions problems,
 *		will still result in an ereport.)
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn relation_openrv_extended(
    relation: *const RangeVar,
    lockmode: LOCKMODE,
    missing_ok: bool,
) -> Relation {
    let relOid: Oid;

    /*
     * Check for shared-cache-inval messages before trying to open the
     * relation.  See comments in relation_openrv().
     */
    if lockmode != NoLock {
        AcceptInvalidationMessages();
    }

    /* Look up and lock the appropriate relation using namespace search */
    relOid = RangeVarGetRelid(relation, lockmode, missing_ok);

    /* Return NULL on not-found */
    if !OidIsValid(relOid) {
        return null_mut();
    }

    /* Let relation_open do the rest */
    relation_open(relOid, NoLock)
}

/* ----------------
 *		relation_close - close any relation
 *
 *		If lockmode is not "NoLock", we then release the specified lock.
 *
 *		Note that it is often sensible to hold a lock beyond relation_close;
 *		in that case, the lock is released automatically at xact end.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn relation_close(relation: Relation, lockmode: LOCKMODE) {
    let mut relid: LockRelId = (*relation).rd_lockInfo.lockRelId;

    Assert!(lockmode >= NoLock && lockmode < MAX_LOCKMODES);

    /* The relcache does the real work... */
    RelationClose(relation);

    if lockmode != NoLock {
        UnlockRelationId(&raw mut relid, lockmode);
    }
}
