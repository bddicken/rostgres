/*-------------------------------------------------------------------------
 *
 * rewriteRemove.rs
 *	  routines for removing rewrite rules
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/rewrite/rewriteRemove.rs
 *
 * Ported from rewriteRemove.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::mem::MaybeUninit;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(RemoveRewriteRuleById(_));

/*
 * Guts of rule deletion.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemoveRewriteRuleById(ruleOid: Oid) {
    pg_func!(RemoveRewriteRuleById);
    let RewriteRelation: Relation;
    let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let rcscan: SysScanDesc;
    let event_relation: Relation;
    let tuple: HeapTuple;
    let eventRelationOid: Oid;

    /*
     * Open the pg_rewrite relation.
     */
    RewriteRelation = table_open(RewriteRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /*
     * Find the tuple for the target rule.
     */
    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_rewrite_oid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(ruleOid),
    );

    rcscan = systable_beginscan(
        RewriteRelation,
        RewriteOidIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    tuple = systable_getnext(rcscan);

    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "could not find tuple for rule %u", ruleOid);
    }

    /*
     * We had better grab AccessExclusiveLock to ensure that no queries are
     * going on that might depend on this rule.  (Note: a weaker lock would
     * suffice if it's not an ON SELECT rule.)
     */
    eventRelationOid = (*(GETSTRUCT(tuple) as Form_pg_rewrite)).ev_class;
    event_relation = table_open(eventRelationOid, AccessExclusiveLock as LOCKMODE);

    if !allowSystemTableMods && IsSystemRelation(event_relation) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "permission denied: \"%s\" is a system catalog",
                RelationGetRelationName(event_relation)
            )
        );
    }

    /*
     * Now delete the pg_rewrite tuple for the rule
     */
    CatalogTupleDelete(RewriteRelation, &raw mut (*tuple).t_self);

    systable_endscan(rcscan);

    table_close(RewriteRelation, RowExclusiveLock as LOCKMODE);

    /*
     * Issue shared-inval notice to force all backends (including me!) to
     * update relcache entries with the new rule set.
     */
    CacheInvalidateRelcache(event_relation);

    /* Close rel, but keep lock till commit... */
    table_close(event_relation, NoLock as LOCKMODE);
}
