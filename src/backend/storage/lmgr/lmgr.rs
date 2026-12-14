/*-------------------------------------------------------------------------
 *
 * lmgr.rs
 *	  POSTGRES lock manager code
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/storage/lmgr/lmgr.rs
 *
 * Ported from lmgr.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * Each LOCKTAG local is filled in completely by a SET_LOCKTAG_* twin before
 * it is read, so it is a MaybeUninit, as the C leaves it uninitialized.
 * (LOCKTAG has no padding: its six fields fill its 16 bytes.)
 */

use core::ffi::*;
use core::mem::{MaybeUninit, offset_of, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(RelationInitLockInfo(_));
pg_check_decl!(LockRelationOid(_, _));
pg_check_decl!(ConditionalLockRelationOid(_, _));
pg_check_decl!(LockRelationId(_, _));
pg_check_decl!(UnlockRelationId(_, _));
pg_check_decl!(UnlockRelationOid(_, _));
pg_check_decl!(LockRelation(_, _));
pg_check_decl!(ConditionalLockRelation(_, _));
pg_check_decl!(UnlockRelation(_, _));
pg_check_decl!(CheckRelationLockedByMe(_, _, _));
pg_check_decl!(CheckRelationOidLockedByMe(_, _, _));
pg_check_decl!(LockHasWaitersRelation(_, _));
pg_check_decl!(LockRelationIdForSession(_, _));
pg_check_decl!(UnlockRelationIdForSession(_, _));
pg_check_decl!(LockRelationForExtension(_, _));
pg_check_decl!(ConditionalLockRelationForExtension(_, _));
pg_check_decl!(RelationExtensionLockWaiterCount(_));
pg_check_decl!(UnlockRelationForExtension(_, _));
pg_check_decl!(LockDatabaseFrozenIds(_));
pg_check_decl!(LockPage(_, _, _));
pg_check_decl!(ConditionalLockPage(_, _, _));
pg_check_decl!(UnlockPage(_, _, _));
pg_check_decl!(LockTuple(_, _, _));
pg_check_decl!(ConditionalLockTuple(_, _, _, _));
pg_check_decl!(UnlockTuple(_, _, _));
pg_check_decl!(XactLockTableInsert(_));
pg_check_decl!(XactLockTableDelete(_));
pg_check_decl!(XactLockTableWait(_, _, _, _));
pg_check_decl!(ConditionalXactLockTableWait(_, _));
pg_check_decl!(SpeculativeInsertionLockAcquire(_));
pg_check_decl!(SpeculativeInsertionLockRelease(_));
pg_check_decl!(SpeculativeInsertionWait(_, _));
pg_check_decl!(WaitForLockersMultiple(_, _, _));
pg_check_decl!(WaitForLockers(_, _, _));
pg_check_decl!(LockDatabaseObject(_, _, _, _));
pg_check_decl!(ConditionalLockDatabaseObject(_, _, _, _));
pg_check_decl!(UnlockDatabaseObject(_, _, _, _));
pg_check_decl!(LockSharedObject(_, _, _, _));
pg_check_decl!(ConditionalLockSharedObject(_, _, _, _));
pg_check_decl!(UnlockSharedObject(_, _, _, _));
pg_check_decl!(LockSharedObjectForSession(_, _, _, _));
pg_check_decl!(UnlockSharedObjectForSession(_, _, _, _));
pg_check_decl!(LockApplyTransactionForSession(_, _, _, _));
pg_check_decl!(UnlockApplyTransactionForSession(_, _, _, _));
pg_check_decl!(DescribeLockTag(_, _));
pg_check_decl!(GetLockNameFromTagType(_));

/*
 * Per-backend counter for generating speculative insertion tokens.
 *
 * This may wrap around, but that's OK as it's only used for the short
 * duration between inserting a tuple and checking that there are no (unique)
 * constraint violations.  It's theoretically possible that a backend sees a
 * tuple that was speculatively inserted by another backend, but before it has
 * started waiting on the token, the other backend completes its insertion,
 * and then performs 2^32 unrelated insertions.  And after all that, the
 * first backend finally calls SpeculativeInsertionLockAcquire(), with the
 * intention of waiting for the first insertion to complete, but ends up
 * waiting for the latest unrelated insertion instead.  Even then, nothing
 * particularly bad happens: in the worst case they deadlock, causing one of
 * the transactions to abort.
 */
static mut speculativeInsertionToken: uint32 = 0;

/*
 * Struct to hold context info for transaction lock waits.
 *
 * 'oper' is the operation that needs to wait for the other transaction; 'rel'
 * and 'ctid' specify the address of the tuple being waited for.
 */
#[repr(C)]
struct XactLockTableWaitInfo {
    oper: XLTW_Oper,
    rel: Relation,
    ctid: *const ItemPointerData,
}

/* the layout of the C's struct (checked against the C with sizeof/offsetof) */
const _: () = assert!(size_of::<XactLockTableWaitInfo>() == 24);
const _: () = assert!(offset_of!(XactLockTableWaitInfo, oper) == 0);
const _: () = assert!(offset_of!(XactLockTableWaitInfo, rel) == 8);
const _: () = assert!(offset_of!(XactLockTableWaitInfo, ctid) == 16);

/* static void XactLockTableWaitErrorCb(void *arg); */

/*
 * RelationInitLockInfo
 *		Initializes the lock information in a relation descriptor.
 *
 *		relcache.c must call this during creation of any reldesc.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationInitLockInfo(relation: Relation) {
    Assert!(RelationIsValid(relation));
    Assert!(OidIsValid(RelationGetRelid(relation)));

    (*relation).rd_lockInfo.lockRelId.relId = RelationGetRelid(relation);

    if (*(*relation).rd_rel).relisshared {
        (*relation).rd_lockInfo.lockRelId.dbId = InvalidOid;
    } else {
        (*relation).rd_lockInfo.lockRelId.dbId = MyDatabaseId;
    }
}

/*
 * SetLocktagRelationOid
 *		Set up a locktag for a relation, given only relation OID
 */
#[inline]
unsafe fn SetLocktagRelationOid(tag: *mut LOCKTAG, relid: Oid) {
    let dbid: Oid;

    /*
     * PERF: IsSharedRelation() compares relid with each of the OIDs of the
     * shared catalogs, their indexes and their toast tables, and is true for
     * those only.  Every one of them is below FirstGenbkiObjectId
     * (SHARED_RELATION_OIDS, checked at compile time), so a relid at or
     * above it, which is every user table and index, is not shared, and the
     * call is skipped.
     */
    if relid >= FirstGenbkiObjectId as Oid {
        dbid = MyDatabaseId;
    } else if IsSharedRelation(relid) {
        dbid = InvalidOid;
    } else {
        dbid = MyDatabaseId;
    }

    SET_LOCKTAG_RELATION(tag, dbid, relid);
}

/*
 * The OIDs for which catalog.c's IsSharedRelation() is true, in its order.
 */
const SHARED_RELATION_OIDS: [Oid; 46] = [
    AuthIdRelationId as Oid,
    AuthMemRelationId as Oid,
    DatabaseRelationId as Oid,
    DbRoleSettingRelationId as Oid,
    ParameterAclRelationId as Oid,
    ReplicationOriginRelationId as Oid,
    SharedDependRelationId as Oid,
    SharedDescriptionRelationId as Oid,
    SharedSecLabelRelationId as Oid,
    SubscriptionRelationId as Oid,
    TableSpaceRelationId as Oid,
    AuthIdOidIndexId as Oid,
    AuthIdRolnameIndexId as Oid,
    AuthMemMemRoleIndexId as Oid,
    AuthMemRoleMemIndexId as Oid,
    AuthMemOidIndexId as Oid,
    AuthMemGrantorIndexId as Oid,
    DatabaseNameIndexId as Oid,
    DatabaseOidIndexId as Oid,
    DbRoleSettingDatidRolidIndexId as Oid,
    ParameterAclOidIndexId as Oid,
    ParameterAclParnameIndexId as Oid,
    ReplicationOriginIdentIndex as Oid,
    ReplicationOriginNameIndex as Oid,
    SharedDependDependerIndexId as Oid,
    SharedDependReferenceIndexId as Oid,
    SharedDescriptionObjIndexId as Oid,
    SharedSecLabelObjectIndexId as Oid,
    SubscriptionNameIndexId as Oid,
    SubscriptionObjectIndexId as Oid,
    TablespaceNameIndexId as Oid,
    TablespaceOidIndexId as Oid,
    PgDatabaseToastTable as Oid,
    PgDatabaseToastIndex as Oid,
    PgDbRoleSettingToastTable as Oid,
    PgDbRoleSettingToastIndex as Oid,
    PgParameterAclToastTable as Oid,
    PgParameterAclToastIndex as Oid,
    PgShdescriptionToastTable as Oid,
    PgShdescriptionToastIndex as Oid,
    PgShseclabelToastTable as Oid,
    PgShseclabelToastIndex as Oid,
    PgSubscriptionToastTable as Oid,
    PgSubscriptionToastIndex as Oid,
    PgTablespaceToastTable as Oid,
    PgTablespaceToastIndex as Oid,
];
const _: () = {
    let mut i = 0;
    while i < SHARED_RELATION_OIDS.len() {
        assert!(SHARED_RELATION_OIDS[i] < FirstGenbkiObjectId as Oid);
        i += 1;
    }
};

/*
 *		LockRelationOid
 *
 * Lock a relation given only its OID.  This should generally be used
 * before attempting to open the relation's relcache entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockRelationOid(relid: Oid, lockmode: LOCKMODE) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();
    let mut locallock: *mut LOCALLOCK = null_mut();
    let res: LockAcquireResult;

    SetLocktagRelationOid(tag.as_mut_ptr(), relid);

    res = LockAcquireExtended(
        tag.as_ptr(),
        lockmode,
        false,
        false,
        true,
        &raw mut locallock,
        false,
    );

    /*
     * Now that we have the lock, check for invalidation messages, so that we
     * will update or flush any stale relcache entry before we try to use it.
     * RangeVarGetRelid() specifically relies on us for this.  We can skip
     * this in the not-uncommon case that we already had the same type of lock
     * being requested, since then no one else could have modified the
     * relcache entry in an undesirable way.  (In the case where our own xact
     * modifies the rel, the relcache update happens via
     * CommandCounterIncrement, not here.)
     *
     * However, in corner cases where code acts on tables (usually catalogs)
     * recursively, we might get here while still processing invalidation
     * messages in some outer execution of this function or a sibling.  The
     * "cleared" status of the lock tells us whether we really are done
     * absorbing relevant inval messages.
     */
    if res != LOCKACQUIRE_ALREADY_CLEAR {
        AcceptInvalidationMessages();
        MarkLockClear(locallock);
    }
}

/*
 *		ConditionalLockRelationOid
 *
 * As above, but only lock if we can get the lock without blocking.
 * Returns true iff the lock was acquired.
 *
 * NOTE: we do not currently need conditional versions of all the
 * LockXXX routines in this file, but they could easily be added if needed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ConditionalLockRelationOid(relid: Oid, lockmode: LOCKMODE) -> bool {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();
    let mut locallock: *mut LOCALLOCK = null_mut();
    let res: LockAcquireResult;

    SetLocktagRelationOid(tag.as_mut_ptr(), relid);

    res = LockAcquireExtended(
        tag.as_ptr(),
        lockmode,
        false,
        true,
        true,
        &raw mut locallock,
        false,
    );

    if res == LOCKACQUIRE_NOT_AVAIL {
        return false;
    }

    /*
     * Now that we have the lock, check for invalidation messages; see notes
     * in LockRelationOid.
     */
    if res != LOCKACQUIRE_ALREADY_CLEAR {
        AcceptInvalidationMessages();
        MarkLockClear(locallock);
    }

    return true;
}

/*
 *		LockRelationId
 *
 * Lock, given a LockRelId.  Same as LockRelationOid but take LockRelId as an
 * input.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockRelationId(relid: *mut LockRelId, lockmode: LOCKMODE) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();
    let mut locallock: *mut LOCALLOCK = null_mut();
    let res: LockAcquireResult;

    SET_LOCKTAG_RELATION(tag.as_mut_ptr(), (*relid).dbId, (*relid).relId);

    res = LockAcquireExtended(
        tag.as_ptr(),
        lockmode,
        false,
        false,
        true,
        &raw mut locallock,
        false,
    );

    /*
     * Now that we have the lock, check for invalidation messages; see notes
     * in LockRelationOid.
     */
    if res != LOCKACQUIRE_ALREADY_CLEAR {
        AcceptInvalidationMessages();
        MarkLockClear(locallock);
    }
}

/*
 *		UnlockRelationId
 *
 * Unlock, given a LockRelId.  This is preferred over UnlockRelationOid
 * for speed reasons.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UnlockRelationId(relid: *mut LockRelId, lockmode: LOCKMODE) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_RELATION(tag.as_mut_ptr(), (*relid).dbId, (*relid).relId);

    LockRelease(tag.as_ptr(), lockmode, false);
}

/*
 *		UnlockRelationOid
 *
 * Unlock, given only a relation Oid.  Use UnlockRelationId if you can.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UnlockRelationOid(relid: Oid, lockmode: LOCKMODE) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SetLocktagRelationOid(tag.as_mut_ptr(), relid);

    LockRelease(tag.as_ptr(), lockmode, false);
}

/*
 *		LockRelation
 *
 * This is a convenience routine for acquiring an additional lock on an
 * already-open relation.  Never try to do "relation_open(foo, NoLock)"
 * and then lock with this.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockRelation(relation: Relation, lockmode: LOCKMODE) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();
    let mut locallock: *mut LOCALLOCK = null_mut();
    let res: LockAcquireResult;

    SET_LOCKTAG_RELATION(
        tag.as_mut_ptr(),
        (*relation).rd_lockInfo.lockRelId.dbId,
        (*relation).rd_lockInfo.lockRelId.relId,
    );

    res = LockAcquireExtended(
        tag.as_ptr(),
        lockmode,
        false,
        false,
        true,
        &raw mut locallock,
        false,
    );

    /*
     * Now that we have the lock, check for invalidation messages; see notes
     * in LockRelationOid.
     */
    if res != LOCKACQUIRE_ALREADY_CLEAR {
        AcceptInvalidationMessages();
        MarkLockClear(locallock);
    }
}

/*
 *		ConditionalLockRelation
 *
 * This is a convenience routine for acquiring an additional lock on an
 * already-open relation.  Never try to do "relation_open(foo, NoLock)"
 * and then lock with this.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ConditionalLockRelation(relation: Relation, lockmode: LOCKMODE) -> bool {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();
    let mut locallock: *mut LOCALLOCK = null_mut();
    let res: LockAcquireResult;

    SET_LOCKTAG_RELATION(
        tag.as_mut_ptr(),
        (*relation).rd_lockInfo.lockRelId.dbId,
        (*relation).rd_lockInfo.lockRelId.relId,
    );

    res = LockAcquireExtended(
        tag.as_ptr(),
        lockmode,
        false,
        true,
        true,
        &raw mut locallock,
        false,
    );

    if res == LOCKACQUIRE_NOT_AVAIL {
        return false;
    }

    /*
     * Now that we have the lock, check for invalidation messages; see notes
     * in LockRelationOid.
     */
    if res != LOCKACQUIRE_ALREADY_CLEAR {
        AcceptInvalidationMessages();
        MarkLockClear(locallock);
    }

    return true;
}

/*
 *		UnlockRelation
 *
 * This is a convenience routine for unlocking a relation without also
 * closing it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UnlockRelation(relation: Relation, lockmode: LOCKMODE) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_RELATION(
        tag.as_mut_ptr(),
        (*relation).rd_lockInfo.lockRelId.dbId,
        (*relation).rd_lockInfo.lockRelId.relId,
    );

    LockRelease(tag.as_ptr(), lockmode, false);
}

/*
 *		CheckRelationLockedByMe
 *
 * Returns true if current transaction holds a lock on 'relation' of mode
 * 'lockmode'.  If 'orstronger' is true, a stronger lockmode is also OK.
 * ("Stronger" is defined as "numerically higher", which is a bit
 * semantically dubious but is OK for the purposes we use this for.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckRelationLockedByMe(
    relation: Relation,
    lockmode: LOCKMODE,
    orstronger: bool,
) -> bool {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_RELATION(
        tag.as_mut_ptr(),
        (*relation).rd_lockInfo.lockRelId.dbId,
        (*relation).rd_lockInfo.lockRelId.relId,
    );

    return LockHeldByMe(tag.as_ptr(), lockmode, orstronger);
}

/*
 *		CheckRelationOidLockedByMe
 *
 * Like the above, but takes an OID as argument.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckRelationOidLockedByMe(
    relid: Oid,
    lockmode: LOCKMODE,
    orstronger: bool,
) -> bool {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SetLocktagRelationOid(tag.as_mut_ptr(), relid);

    return LockHeldByMe(tag.as_ptr(), lockmode, orstronger);
}

/*
 *		LockHasWaitersRelation
 *
 * This is a function to check whether someone else is waiting for a
 * lock which we are currently holding.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockHasWaitersRelation(relation: Relation, lockmode: LOCKMODE) -> bool {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_RELATION(
        tag.as_mut_ptr(),
        (*relation).rd_lockInfo.lockRelId.dbId,
        (*relation).rd_lockInfo.lockRelId.relId,
    );

    return LockHasWaiters(tag.as_ptr(), lockmode, false);
}

/*
 *		LockRelationIdForSession
 *
 * This routine grabs a session-level lock on the target relation.  The
 * session lock persists across transaction boundaries.  It will be removed
 * when UnlockRelationIdForSession() is called, or if an ereport(ERROR) occurs,
 * or if the backend exits.
 *
 * Note that one should also grab a transaction-level lock on the rel
 * in any transaction that actually uses the rel, to ensure that the
 * relcache entry is up to date.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockRelationIdForSession(relid: *mut LockRelId, lockmode: LOCKMODE) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_RELATION(tag.as_mut_ptr(), (*relid).dbId, (*relid).relId);

    let _ = LockAcquire(tag.as_ptr(), lockmode, true, false);
}

/*
 *		UnlockRelationIdForSession
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UnlockRelationIdForSession(relid: *mut LockRelId, lockmode: LOCKMODE) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_RELATION(tag.as_mut_ptr(), (*relid).dbId, (*relid).relId);

    LockRelease(tag.as_ptr(), lockmode, true);
}

/*
 *		LockRelationForExtension
 *
 * This lock tag is used to interlock addition of pages to relations.
 * We need such locking because bufmgr/smgr definition of P_NEW is not
 * race-condition-proof.
 *
 * We assume the caller is already holding some type of regular lock on
 * the relation, so no AcceptInvalidationMessages call is needed here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockRelationForExtension(relation: Relation, lockmode: LOCKMODE) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_RELATION_EXTEND(
        tag.as_mut_ptr(),
        (*relation).rd_lockInfo.lockRelId.dbId,
        (*relation).rd_lockInfo.lockRelId.relId,
    );

    let _ = LockAcquire(tag.as_ptr(), lockmode, false, false);
}

/*
 *		ConditionalLockRelationForExtension
 *
 * As above, but only lock if we can get the lock without blocking.
 * Returns true iff the lock was acquired.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ConditionalLockRelationForExtension(
    relation: Relation,
    lockmode: LOCKMODE,
) -> bool {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_RELATION_EXTEND(
        tag.as_mut_ptr(),
        (*relation).rd_lockInfo.lockRelId.dbId,
        (*relation).rd_lockInfo.lockRelId.relId,
    );

    return LockAcquire(tag.as_ptr(), lockmode, false, true) != LOCKACQUIRE_NOT_AVAIL;
}

/*
 *		RelationExtensionLockWaiterCount
 *
 * Count the number of processes waiting for the given relation extension lock.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationExtensionLockWaiterCount(relation: Relation) -> c_int {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_RELATION_EXTEND(
        tag.as_mut_ptr(),
        (*relation).rd_lockInfo.lockRelId.dbId,
        (*relation).rd_lockInfo.lockRelId.relId,
    );

    return LockWaiterCount(tag.as_ptr());
}

/*
 *		UnlockRelationForExtension
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UnlockRelationForExtension(relation: Relation, lockmode: LOCKMODE) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_RELATION_EXTEND(
        tag.as_mut_ptr(),
        (*relation).rd_lockInfo.lockRelId.dbId,
        (*relation).rd_lockInfo.lockRelId.relId,
    );

    LockRelease(tag.as_ptr(), lockmode, false);
}

/*
 *		LockDatabaseFrozenIds
 *
 * This allows one backend per database to execute vac_update_datfrozenxid().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockDatabaseFrozenIds(lockmode: LOCKMODE) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_DATABASE_FROZEN_IDS(tag.as_mut_ptr(), MyDatabaseId);

    let _ = LockAcquire(tag.as_ptr(), lockmode, false, false);
}

/*
 *		LockPage
 *
 * Obtain a page-level lock.  This is currently used by some index access
 * methods to lock individual index pages.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockPage(relation: Relation, blkno: BlockNumber, lockmode: LOCKMODE) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_PAGE(
        tag.as_mut_ptr(),
        (*relation).rd_lockInfo.lockRelId.dbId,
        (*relation).rd_lockInfo.lockRelId.relId,
        blkno,
    );

    let _ = LockAcquire(tag.as_ptr(), lockmode, false, false);
}

/*
 *		ConditionalLockPage
 *
 * As above, but only lock if we can get the lock without blocking.
 * Returns true iff the lock was acquired.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ConditionalLockPage(
    relation: Relation,
    blkno: BlockNumber,
    lockmode: LOCKMODE,
) -> bool {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_PAGE(
        tag.as_mut_ptr(),
        (*relation).rd_lockInfo.lockRelId.dbId,
        (*relation).rd_lockInfo.lockRelId.relId,
        blkno,
    );

    return LockAcquire(tag.as_ptr(), lockmode, false, true) != LOCKACQUIRE_NOT_AVAIL;
}

/*
 *		UnlockPage
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UnlockPage(relation: Relation, blkno: BlockNumber, lockmode: LOCKMODE) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_PAGE(
        tag.as_mut_ptr(),
        (*relation).rd_lockInfo.lockRelId.dbId,
        (*relation).rd_lockInfo.lockRelId.relId,
        blkno,
    );

    LockRelease(tag.as_ptr(), lockmode, false);
}

/*
 *		LockTuple
 *
 * Obtain a tuple-level lock.  This is used in a less-than-intuitive fashion
 * because we can't afford to keep a separate lock in shared memory for every
 * tuple.  See heap_lock_tuple before using this!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockTuple(
    relation: Relation,
    tid: *const ItemPointerData,
    lockmode: LOCKMODE,
) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_TUPLE(
        tag.as_mut_ptr(),
        (*relation).rd_lockInfo.lockRelId.dbId,
        (*relation).rd_lockInfo.lockRelId.relId,
        ItemPointerGetBlockNumber(tid),
        ItemPointerGetOffsetNumber(tid),
    );

    let _ = LockAcquire(tag.as_ptr(), lockmode, false, false);
}

/*
 *		ConditionalLockTuple
 *
 * As above, but only lock if we can get the lock without blocking.
 * Returns true iff the lock was acquired.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ConditionalLockTuple(
    relation: Relation,
    tid: *const ItemPointerData,
    lockmode: LOCKMODE,
    logLockFailure: bool,
) -> bool {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_TUPLE(
        tag.as_mut_ptr(),
        (*relation).rd_lockInfo.lockRelId.dbId,
        (*relation).rd_lockInfo.lockRelId.relId,
        ItemPointerGetBlockNumber(tid),
        ItemPointerGetOffsetNumber(tid),
    );

    return LockAcquireExtended(
        tag.as_ptr(),
        lockmode,
        false,
        true,
        true,
        null_mut(),
        logLockFailure,
    ) != LOCKACQUIRE_NOT_AVAIL;
}

/*
 *		UnlockTuple
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UnlockTuple(
    relation: Relation,
    tid: *const ItemPointerData,
    lockmode: LOCKMODE,
) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_TUPLE(
        tag.as_mut_ptr(),
        (*relation).rd_lockInfo.lockRelId.dbId,
        (*relation).rd_lockInfo.lockRelId.relId,
        ItemPointerGetBlockNumber(tid),
        ItemPointerGetOffsetNumber(tid),
    );

    LockRelease(tag.as_ptr(), lockmode, false);
}

/*
 *		XactLockTableInsert
 *
 * Insert a lock showing that the given transaction ID is running ---
 * this is done when an XID is acquired by a transaction or subtransaction.
 * The lock can then be used to wait for the transaction to finish.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XactLockTableInsert(xid: TransactionId) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_TRANSACTION(tag.as_mut_ptr(), xid);

    let _ = LockAcquire(tag.as_ptr(), ExclusiveLock, false, false);
}

/*
 *		XactLockTableDelete
 *
 * Delete the lock showing that the given transaction ID is running.
 * (This is never used for main transaction IDs; those locks are only
 * released implicitly at transaction end.  But we do use it for subtrans IDs.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XactLockTableDelete(xid: TransactionId) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_TRANSACTION(tag.as_mut_ptr(), xid);

    LockRelease(tag.as_ptr(), ExclusiveLock, false);
}

/*
 *		XactLockTableWait
 *
 * Wait for the specified transaction to commit or abort.  If an operation
 * is specified, an error context callback is set up.  If 'oper' is passed as
 * None, no error context callback is set up.
 *
 * Note that this does the right thing for subtransactions: if we wait on a
 * subtransaction, we will exit as soon as it aborts or its top parent commits.
 * It takes some extra work to ensure this, because to save on shared memory
 * the XID lock of a subtransaction is released when it ends, whether
 * successfully or unsuccessfully.  So we have to check if it's "still running"
 * and if so wait for its parent.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XactLockTableWait(
    mut xid: TransactionId,
    rel: Relation,
    ctid: *const ItemPointerData,
    oper: XLTW_Oper,
) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();
    let mut info: XactLockTableWaitInfo = zeroed(); /* uninitialized in the C */
    let mut callback: ErrorContextCallback = zeroed(); /* uninitialized in the C */
    let mut first: bool = true;

    /*
     * If an operation is specified, set up our verbose error context
     * callback.
     */
    if oper != XLTW_None {
        Assert!(RelationIsValid(rel));
        Assert!(ItemPointerIsValid(ctid));

        info.rel = rel;
        info.ctid = ctid;
        info.oper = oper;

        callback.callback = Some(XactLockTableWaitErrorCb);
        callback.arg = &raw mut info as *mut c_void;
        callback.previous = error_context_stack;
        error_context_stack = &raw mut callback;
    }

    loop {
        Assert!(TransactionIdIsValid(xid));
        Assert!(!TransactionIdEquals(xid, GetTopTransactionIdIfAny()));

        SET_LOCKTAG_TRANSACTION(tag.as_mut_ptr(), xid);

        let _ = LockAcquire(tag.as_ptr(), ShareLock, false, false);

        LockRelease(tag.as_ptr(), ShareLock, false);

        if !TransactionIdIsInProgress(xid) {
            break;
        }

        /*
         * If the Xid belonged to a subtransaction, then the lock would have
         * gone away as soon as it was finished; for correct tuple visibility,
         * the right action is to wait on its parent transaction to go away.
         * But instead of going levels up one by one, we can just wait for the
         * topmost transaction to finish with the same end result, which also
         * incurs less locktable traffic.
         *
         * Some uses of this function don't involve tuple visibility -- such
         * as when building snapshots for logical decoding.  It is possible to
         * see a transaction in ProcArray before it registers itself in the
         * locktable.  The topmost transaction in that case is the same xid,
         * so we try again after a short sleep.  (Don't sleep the first time
         * through, to avoid slowing down the normal case.)
         */
        if !first {
            CHECK_FOR_INTERRUPTS();
            pg_usleep(1000);
        }
        first = false;
        xid = SubTransGetTopmostTransaction(xid);
    }

    if oper != XLTW_None {
        error_context_stack = callback.previous;
    }
}

/*
 *		ConditionalXactLockTableWait
 *
 * As above, but only lock if we can get the lock without blocking.
 * Returns true if the lock was acquired.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ConditionalXactLockTableWait(
    mut xid: TransactionId,
    logLockFailure: bool,
) -> bool {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();
    let mut first: bool = true;

    loop {
        Assert!(TransactionIdIsValid(xid));
        Assert!(!TransactionIdEquals(xid, GetTopTransactionIdIfAny()));

        SET_LOCKTAG_TRANSACTION(tag.as_mut_ptr(), xid);

        if LockAcquireExtended(
            tag.as_ptr(),
            ShareLock,
            false,
            true,
            true,
            null_mut(),
            logLockFailure,
        ) == LOCKACQUIRE_NOT_AVAIL
        {
            return false;
        }

        LockRelease(tag.as_ptr(), ShareLock, false);

        if !TransactionIdIsInProgress(xid) {
            break;
        }

        /* See XactLockTableWait about this case */
        if !first {
            CHECK_FOR_INTERRUPTS();
            pg_usleep(1000);
        }
        first = false;
        xid = SubTransGetTopmostTransaction(xid);
    }

    return true;
}

/*
 *		SpeculativeInsertionLockAcquire
 *
 * Insert a lock showing that the given transaction ID is inserting a tuple,
 * but hasn't yet decided whether it's going to keep it.  The lock can then be
 * used to wait for the decision to go ahead with the insertion, or aborting
 * it.
 *
 * The token is used to distinguish multiple insertions by the same
 * transaction.  It is returned to caller.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SpeculativeInsertionLockAcquire(xid: TransactionId) -> uint32 {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    /* uint32, wrapping by design (see the comment on the variable) */
    speculativeInsertionToken = speculativeInsertionToken.wrapping_add(1);

    /*
     * Check for wrap-around. Zero means no token is held, so don't use that.
     */
    if speculativeInsertionToken == 0 {
        speculativeInsertionToken = 1;
    }

    SET_LOCKTAG_SPECULATIVE_INSERTION(tag.as_mut_ptr(), xid, speculativeInsertionToken);

    let _ = LockAcquire(tag.as_ptr(), ExclusiveLock, false, false);

    return speculativeInsertionToken;
}

/*
 *		SpeculativeInsertionLockRelease
 *
 * Delete the lock showing that the given transaction is speculatively
 * inserting a tuple.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SpeculativeInsertionLockRelease(xid: TransactionId) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_SPECULATIVE_INSERTION(tag.as_mut_ptr(), xid, speculativeInsertionToken);

    LockRelease(tag.as_ptr(), ExclusiveLock, false);
}

/*
 *		SpeculativeInsertionWait
 *
 * Wait for the specified transaction to finish or abort the insertion of a
 * tuple.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SpeculativeInsertionWait(xid: TransactionId, token: uint32) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_SPECULATIVE_INSERTION(tag.as_mut_ptr(), xid, token);

    Assert!(TransactionIdIsValid(xid));
    Assert!(token != 0);

    let _ = LockAcquire(tag.as_ptr(), ShareLock, false, false);
    LockRelease(tag.as_ptr(), ShareLock, false);
}

/*
 * XactLockTableWaitErrorCb
 *		Error context callback for transaction lock waits.
 */
unsafe extern "C" fn XactLockTableWaitErrorCb(arg: *mut c_void) {
    let info: *mut XactLockTableWaitInfo = arg as *mut XactLockTableWaitInfo;

    /*
     * We would like to print schema name too, but that would require a
     * syscache lookup.
     */
    if (*info).oper != XLTW_None && ItemPointerIsValid((*info).ctid) && RelationIsValid((*info).rel)
    {
        let cxt: *const c_char;

        /* each gettext_noop("...") is the bare literal, as the C macro expands to it */
        match (*info).oper {
            XLTW_Update => {
                cxt = c"while updating tuple (%u,%u) in relation \"%s\"".as_ptr();
            }
            XLTW_Delete => {
                cxt = c"while deleting tuple (%u,%u) in relation \"%s\"".as_ptr();
            }
            XLTW_Lock => {
                cxt = c"while locking tuple (%u,%u) in relation \"%s\"".as_ptr();
            }
            XLTW_LockUpdated => {
                cxt = c"while locking updated version (%u,%u) of tuple in relation \"%s\"".as_ptr();
            }
            XLTW_InsertIndex => {
                cxt = c"while inserting index tuple (%u,%u) in relation \"%s\"".as_ptr();
            }
            XLTW_InsertIndexUnique => {
                cxt = c"while checking uniqueness of tuple (%u,%u) in relation \"%s\"".as_ptr();
            }
            XLTW_FetchUpdated => {
                cxt = c"while rechecking updated tuple (%u,%u) in relation \"%s\"".as_ptr();
            }
            XLTW_RecheckExclusionConstr => {
                cxt = c"while checking exclusion constraint on tuple (%u,%u) in relation \"%s\""
                    .as_ptr();
            }

            _ => {
                return;
            }
        }

        /*
         * errcontext(cxt, ...): the format is a variable, so the C
         * functions are called directly (the errcontext! macro takes a
         * literal).  Each of the eight formats above takes the three
         * arguments passed, in this order: %u a BlockNumber, %u an
         * OffsetNumber (promoted to int, as a variadic argument is in C),
         * %s the relation's name.
         */
        set_errcontext_domain(TEXTDOMAIN);
        errcontext_msg(
            cxt,
            ItemPointerGetBlockNumber((*info).ctid),
            ItemPointerGetOffsetNumber((*info).ctid) as c_int,
            RelationGetRelationName((*info).rel),
        );
    }
}

/*
 * WaitForLockersMultiple
 *		Wait until no transaction holds locks that conflict with the given
 *		locktags at the given lockmode.
 *
 * To do this, obtain the current list of lockers, and wait on their VXIDs
 * until they are finished.
 *
 * Note we don't try to acquire the locks on the given locktags, only the
 * VXIDs and XIDs of their lock holders; if somebody grabs a conflicting lock
 * on the objects after we obtained our initial list of lockers, we will not
 * wait for them.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WaitForLockersMultiple(
    locktags: *mut List,
    lockmode: LOCKMODE,
    progress: bool,
) {
    let mut holders: *mut List = NIL;
    let mut lc: *mut ListCell;
    let mut total: c_int = 0;
    let mut done: c_int = 0;

    /* Done if no locks to wait for */
    if locktags == NIL {
        return;
    }

    /* Collect the transactions we need to wait on */
    foreach!(lc, locktags, {
        let locktag: *mut LOCKTAG = *lfirst(lc) as *mut LOCKTAG;
        let mut count: c_int = 0; /* uninitialized in the C */

        holders = lappend(
            holders,
            GetLockConflicts(
                locktag,
                lockmode,
                if progress { &raw mut count } else { null_mut() },
            ) as *mut c_void,
        );
        if progress {
            /* int arithmetic, wrapping as -fwrapv */
            total = total.wrapping_add(count);
        }
    });

    if progress {
        pgstat_progress_update_param(PROGRESS_WAITFOR_TOTAL, total as int64);
    }

    /*
     * Note: GetLockConflicts() never reports our own xid, hence we need not
     * check for that.  Also, prepared xacts are reported and awaited.
     */

    /* Finally wait for each such transaction to complete */
    foreach!(lc, holders, {
        let mut lockholders: *mut VirtualTransactionId = *lfirst(lc) as *mut VirtualTransactionId;

        while VirtualTransactionIdIsValid(*lockholders) {
            /* If requested, publish who we're going to wait for. */
            if progress {
                let holder: *mut PGPROC = ProcNumberGetProc((*lockholders).procNumber);

                if !holder.is_null() {
                    pgstat_progress_update_param(
                        PROGRESS_WAITFOR_CURRENT_PID,
                        (*holder).pid as int64,
                    );
                }
            }
            VirtualXactLock(*lockholders, true);
            lockholders = lockholders.offset(1);

            if progress {
                /* int arithmetic, wrapping as -fwrapv */
                done = done.wrapping_add(1);
                pgstat_progress_update_param(PROGRESS_WAITFOR_DONE, done as int64);
            }
        }
    });
    if progress {
        let index: [c_int; 3] = [
            PROGRESS_WAITFOR_TOTAL,
            PROGRESS_WAITFOR_DONE,
            PROGRESS_WAITFOR_CURRENT_PID,
        ];
        let values: [int64; 3] = [0, 0, 0];

        pgstat_progress_update_multi_param(3, index.as_ptr(), values.as_ptr());
    }

    list_free_deep(holders);
}

/*
 * WaitForLockers
 *
 * Same as WaitForLockersMultiple, for a single lock tag.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WaitForLockers(
    mut heaplocktag: LOCKTAG,
    lockmode: LOCKMODE,
    progress: bool,
) {
    let l: *mut List;

    l = list_make1(&raw mut heaplocktag);
    WaitForLockersMultiple(l, lockmode, progress);
    list_free(l);
}

/*
 *		LockDatabaseObject
 *
 * Obtain a lock on a general object of the current database.  Don't use
 * this for shared objects (such as tablespaces).  It's unwise to apply it
 * to relations, also, since a lock taken this way will NOT conflict with
 * locks taken via LockRelation and friends.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockDatabaseObject(
    classid: Oid,
    objid: Oid,
    objsubid: uint16,
    lockmode: LOCKMODE,
) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_OBJECT(tag.as_mut_ptr(), MyDatabaseId, classid, objid, objsubid);

    let _ = LockAcquire(tag.as_ptr(), lockmode, false, false);

    /* Make sure syscaches are up-to-date with any changes we waited for */
    AcceptInvalidationMessages();
}

/*
 *		ConditionalLockDatabaseObject
 *
 * As above, but only lock if we can get the lock without blocking.
 * Returns true iff the lock was acquired.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ConditionalLockDatabaseObject(
    classid: Oid,
    objid: Oid,
    objsubid: uint16,
    lockmode: LOCKMODE,
) -> bool {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();
    let mut locallock: *mut LOCALLOCK = null_mut();
    let res: LockAcquireResult;

    SET_LOCKTAG_OBJECT(tag.as_mut_ptr(), MyDatabaseId, classid, objid, objsubid);

    res = LockAcquireExtended(
        tag.as_ptr(),
        lockmode,
        false,
        true,
        true,
        &raw mut locallock,
        false,
    );

    if res == LOCKACQUIRE_NOT_AVAIL {
        return false;
    }

    /*
     * Now that we have the lock, check for invalidation messages; see notes
     * in LockRelationOid.
     */
    if res != LOCKACQUIRE_ALREADY_CLEAR {
        AcceptInvalidationMessages();
        MarkLockClear(locallock);
    }

    return true;
}

/*
 *		UnlockDatabaseObject
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UnlockDatabaseObject(
    classid: Oid,
    objid: Oid,
    objsubid: uint16,
    lockmode: LOCKMODE,
) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_OBJECT(tag.as_mut_ptr(), MyDatabaseId, classid, objid, objsubid);

    LockRelease(tag.as_ptr(), lockmode, false);
}

/*
 *		LockSharedObject
 *
 * Obtain a lock on a shared-across-databases object.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockSharedObject(
    classid: Oid,
    objid: Oid,
    objsubid: uint16,
    lockmode: LOCKMODE,
) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_OBJECT(tag.as_mut_ptr(), InvalidOid, classid, objid, objsubid);

    let _ = LockAcquire(tag.as_ptr(), lockmode, false, false);

    /* Make sure syscaches are up-to-date with any changes we waited for */
    AcceptInvalidationMessages();
}

/*
 *		ConditionalLockSharedObject
 *
 * As above, but only lock if we can get the lock without blocking.
 * Returns true iff the lock was acquired.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ConditionalLockSharedObject(
    classid: Oid,
    objid: Oid,
    objsubid: uint16,
    lockmode: LOCKMODE,
) -> bool {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();
    let mut locallock: *mut LOCALLOCK = null_mut();
    let res: LockAcquireResult;

    SET_LOCKTAG_OBJECT(tag.as_mut_ptr(), InvalidOid, classid, objid, objsubid);

    res = LockAcquireExtended(
        tag.as_ptr(),
        lockmode,
        false,
        true,
        true,
        &raw mut locallock,
        false,
    );

    if res == LOCKACQUIRE_NOT_AVAIL {
        return false;
    }

    /*
     * Now that we have the lock, check for invalidation messages; see notes
     * in LockRelationOid.
     */
    if res != LOCKACQUIRE_ALREADY_CLEAR {
        AcceptInvalidationMessages();
        MarkLockClear(locallock);
    }

    return true;
}

/*
 *		UnlockSharedObject
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UnlockSharedObject(
    classid: Oid,
    objid: Oid,
    objsubid: uint16,
    lockmode: LOCKMODE,
) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_OBJECT(tag.as_mut_ptr(), InvalidOid, classid, objid, objsubid);

    LockRelease(tag.as_ptr(), lockmode, false);
}

/*
 *		LockSharedObjectForSession
 *
 * Obtain a session-level lock on a shared-across-databases object.
 * See LockRelationIdForSession for notes about session-level locks.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockSharedObjectForSession(
    classid: Oid,
    objid: Oid,
    objsubid: uint16,
    lockmode: LOCKMODE,
) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_OBJECT(tag.as_mut_ptr(), InvalidOid, classid, objid, objsubid);

    let _ = LockAcquire(tag.as_ptr(), lockmode, true, false);
}

/*
 *		UnlockSharedObjectForSession
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UnlockSharedObjectForSession(
    classid: Oid,
    objid: Oid,
    objsubid: uint16,
    lockmode: LOCKMODE,
) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_OBJECT(tag.as_mut_ptr(), InvalidOid, classid, objid, objsubid);

    LockRelease(tag.as_ptr(), lockmode, true);
}

/*
 *		LockApplyTransactionForSession
 *
 * Obtain a session-level lock on a transaction being applied on a logical
 * replication subscriber. See LockRelationIdForSession for notes about
 * session-level locks.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LockApplyTransactionForSession(
    suboid: Oid,
    xid: TransactionId,
    objid: uint16,
    lockmode: LOCKMODE,
) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_APPLY_TRANSACTION(tag.as_mut_ptr(), MyDatabaseId, suboid, xid, objid);

    let _ = LockAcquire(tag.as_ptr(), lockmode, true, false);
}

/*
 *		UnlockApplyTransactionForSession
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UnlockApplyTransactionForSession(
    suboid: Oid,
    xid: TransactionId,
    objid: uint16,
    lockmode: LOCKMODE,
) {
    let mut tag: MaybeUninit<LOCKTAG> = MaybeUninit::uninit();

    SET_LOCKTAG_APPLY_TRANSACTION(tag.as_mut_ptr(), MyDatabaseId, suboid, xid, objid);

    LockRelease(tag.as_ptr(), lockmode, true);
}

/*
 * Append a description of a lockable object to buf.
 *
 * Ideally we would print names for the numeric values, but that requires
 * getting locks on system tables, which might cause problems since this is
 * typically used to report deadlock situations.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DescribeLockTag(buf: StringInfo, tag: *const LOCKTAG) {
    match (*tag).locktag_type as LockTagType {
        LOCKTAG_RELATION => {
            appendStringInfo!(
                buf,
                _("relation %u of database %u"),
                (*tag).locktag_field2,
                (*tag).locktag_field1
            );
        }
        LOCKTAG_RELATION_EXTEND => {
            appendStringInfo!(
                buf,
                _("extension of relation %u of database %u"),
                (*tag).locktag_field2,
                (*tag).locktag_field1
            );
        }
        LOCKTAG_DATABASE_FROZEN_IDS => {
            appendStringInfo!(
                buf,
                _("pg_database.datfrozenxid of database %u"),
                (*tag).locktag_field1
            );
        }
        LOCKTAG_PAGE => {
            appendStringInfo!(
                buf,
                _("page %u of relation %u of database %u"),
                (*tag).locktag_field3,
                (*tag).locktag_field2,
                (*tag).locktag_field1
            );
        }
        LOCKTAG_TUPLE => {
            /* locktag_field4, a uint16, is promoted to int; %u reads it as unsigned */
            appendStringInfo!(
                buf,
                _("tuple (%u,%u) of relation %u of database %u"),
                (*tag).locktag_field3,
                (*tag).locktag_field4 as c_uint,
                (*tag).locktag_field2,
                (*tag).locktag_field1
            );
        }
        LOCKTAG_TRANSACTION => {
            appendStringInfo!(buf, _("transaction %u"), (*tag).locktag_field1);
        }
        LOCKTAG_VIRTUALTRANSACTION => {
            /* the uint32 field is passed as is; %d reads it as an int */
            appendStringInfo!(
                buf,
                _("virtual transaction %d/%u"),
                (*tag).locktag_field1 as c_int,
                (*tag).locktag_field2
            );
        }
        LOCKTAG_SPECULATIVE_TOKEN => {
            appendStringInfo!(
                buf,
                _("speculative token %u of transaction %u"),
                (*tag).locktag_field2,
                (*tag).locktag_field1
            );
        }
        LOCKTAG_OBJECT => {
            appendStringInfo!(
                buf,
                _("object %u of class %u of database %u"),
                (*tag).locktag_field3,
                (*tag).locktag_field2,
                (*tag).locktag_field1
            );
        }
        LOCKTAG_USERLOCK => {
            /* reserved for old contrib code, now on pgfoundry */
            appendStringInfo!(
                buf,
                _("user lock [%u,%u,%u]"),
                (*tag).locktag_field1,
                (*tag).locktag_field2,
                (*tag).locktag_field3
            );
        }
        LOCKTAG_ADVISORY => {
            /* locktag_field4, a uint16, is promoted to int; %u reads it as unsigned */
            appendStringInfo!(
                buf,
                _("advisory lock [%u,%u,%u,%u]"),
                (*tag).locktag_field1,
                (*tag).locktag_field2,
                (*tag).locktag_field3,
                (*tag).locktag_field4 as c_uint
            );
        }
        LOCKTAG_APPLY_TRANSACTION => {
            appendStringInfo!(
                buf,
                _("remote transaction %u of subscription %u of database %u"),
                (*tag).locktag_field3,
                (*tag).locktag_field2,
                (*tag).locktag_field1
            );
        }
        _ => {
            appendStringInfo!(
                buf,
                _("unrecognized locktag type %d"),
                (*tag).locktag_type as c_int
            );
        }
    }
}

/*
 * GetLockNameFromTagType
 *
 *	Given locktag type, return the corresponding lock name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetLockNameFromTagType(locktag_type: uint16) -> *const c_char {
    /* the uint16 is promoted to int; LOCKTAG_LAST_TYPE is an enumerator, an int */
    if locktag_type as c_int > LOCKTAG_LAST_TYPE {
        return c"???".as_ptr();
    }
    /* LockTagTypeNames[locktag_type]: an array of unknown size in the header */
    return *(&raw const LockTagTypeNames as *const *const c_char).offset(locktag_type as isize);
}
