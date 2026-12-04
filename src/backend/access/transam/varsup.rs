/*-------------------------------------------------------------------------
 *
 * varsup.rs
 *	  postgres OID & XID variables support routines
 *
 * Copyright (c) 2000-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/access/transam/varsup.rs
 *
 * Ported from varsup.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(GetNewTransactionId(_));
pg_check_decl!(ReadNextFullTransactionId());
pg_check_decl!(AdvanceNextFullTransactionIdPastXid(_));
pg_check_decl!(AdvanceOldestClogXid(_));
pg_check_decl!(SetTransactionIdLimit(_, _));
pg_check_decl!(ForceTransactionIdLimitUpdate());
pg_check_decl!(GetNewObjectId());
pg_check_decl!(StopGeneratingPinnedObjectIds());
#[cfg(USE_ASSERT_CHECKING)]
pg_check_decl!(AssertTransactionIdInAllowableRange(_));

/* Number of OIDs to prefetch (preallocate) per XLOG write */
/* #define VAR_OID_PREFETCH		8192 (an int) */
const VAR_OID_PREFETCH: c_int = 8192;

/* static void VarsupShmemRequest(void *arg); */

/* pointer to variables struct in shared memory */
#[unsafe(no_mangle)]
pub static mut TransamVariables: *mut TransamVariablesData = null_mut();

/* TransamVariables has the type access/transam.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const *mut TransamVariablesData; 2] = [
            &raw const pg_sys::TransamVariables,
            &raw const TransamVariables,
        ];
    }
};

#[unsafe(no_mangle)]
pub static VarsupShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(VarsupShmemRequest),
    init_fn: None,
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* VarsupShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::VarsupShmemCallbacks,
            &raw const VarsupShmemCallbacks,
        ];
    }
};

/*
 * Request shared memory for TransamVariables.
 */
#[allow(unused_variables)]
unsafe extern "C" fn VarsupShmemRequest(arg: *mut c_void) {
    /* the size_t is converted to the field's ssize_t */
    ShmemRequestStruct!(
        name: c"TransamVariables".as_ptr(),
        size: size_of::<TransamVariablesData>() as isize,
        ptr: (&raw mut TransamVariables).cast::<*mut c_void>(),
    );
}

/*
 * Allocate the next FullTransactionId for a new transaction or
 * subtransaction.
 *
 * The new XID is also stored into MyProc->xid/ProcGlobal->xids[] before
 * returning.
 *
 * Note: when this is called, we are actually already inside a valid
 * transaction, since XIDs are now not allocated until the transaction
 * does something.  So it is safe to do a database lookup if we want to
 * issue a warning about XID wrap.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetNewTransactionId(isSubXact: bool) -> FullTransactionId {
    pg_func!(GetNewTransactionId);
    let mut full_xid: FullTransactionId;
    let mut xid: TransactionId;

    /*
     * Workers synchronize transaction state at the beginning of each parallel
     * operation, so we can't account for new XIDs after that point.
     */
    if IsInParallelMode() {
        elog!(
            ERROR,
            "cannot assign TransactionIds during a parallel operation"
        );
    }

    /*
     * During bootstrap initialization, we return the special bootstrap
     * transaction id.
     */
    if IsBootstrapProcessingMode() {
        Assert!(!isSubXact);
        (*MyProc).xid = BootstrapTransactionId;
        *(*ProcGlobal).xids.offset((*MyProc).pgxactoff as isize) = BootstrapTransactionId;
        return FullTransactionIdFromEpochAndXid(0, BootstrapTransactionId);
    }

    /* safety check, we should never get this far in a HS standby */
    if RecoveryInProgress() {
        elog!(ERROR, "cannot assign TransactionIds during recovery");
    }

    LWLockAcquire(XidGenLock(), LW_EXCLUSIVE);

    full_xid = (*TransamVariables).nextXid;
    xid = XidFromFullTransactionId(full_xid);

    /*----------
     * Check to see if it's safe to assign another XID.  This protects against
     * catastrophic data loss due to XID wraparound.  The basic rules are:
     *
     * If we're past xidVacLimit, start trying to force autovacuum cycles.
     * If we're past xidWarnLimit, start issuing warnings.
     * If we're past xidStopLimit, refuse to execute transactions, unless
     * we are running in single-user mode (which gives an escape hatch
     * to the DBA who somehow got past the earlier defenses).
     *
     * Note that this coding also appears in GetNewMultiXactId.
     *----------
     */
    if TransactionIdFollowsOrEquals(xid, (*TransamVariables).xidVacLimit) {
        /*
         * For safety's sake, we release XidGenLock while sending signals,
         * warnings, etc.  This is not so much because we care about
         * preserving concurrency in this situation, as to avoid any
         * possibility of deadlock while doing get_database_name(). First,
         * copy all the shared values we'll need in this path.
         */
        let xidWarnLimit: TransactionId = (*TransamVariables).xidWarnLimit;
        let xidStopLimit: TransactionId = (*TransamVariables).xidStopLimit;
        let xidWrapLimit: TransactionId = (*TransamVariables).xidWrapLimit;
        let oldest_datoid: Oid = (*TransamVariables).oldestXidDB;

        LWLockRelease(XidGenLock());

        /*
         * To avoid swamping the postmaster with signals, we issue the autovac
         * request only once per 64K transaction starts.  This still gives
         * plenty of chances before we get into real trouble.
         */
        /* (xid % 65536) == 0 */
        if IsUnderPostmaster && xid.is_multiple_of(65536) {
            SendPostmasterSignal(PMSIGNAL_START_AUTOVAC_LAUNCHER);
        }

        if IsUnderPostmaster && TransactionIdFollowsOrEquals(xid, xidStopLimit) {
            let oldest_datname: *mut c_char = get_database_name(oldest_datoid);

            /* complain even if that DB has disappeared */
            if !oldest_datname.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!(
                        "database is not accepting commands that assign new transaction IDs to avoid wraparound data loss in database \"%s\"",
                        oldest_datname
                    ),
                    errhint!(
                        "Execute a database-wide VACUUM in that database.\nYou might also need to commit or roll back old prepared transactions, or drop stale replication slots."
                    )
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!(
                        "database is not accepting commands that assign new transaction IDs to avoid wraparound data loss in database with OID %u",
                        oldest_datoid
                    ),
                    errhint!(
                        "Execute a database-wide VACUUM in that database.\nYou might also need to commit or roll back old prepared transactions, or drop stale replication slots."
                    )
                );
            }
        } else if TransactionIdFollowsOrEquals(xid, xidWarnLimit) {
            let oldest_datname: *mut c_char = get_database_name(oldest_datoid);

            /* complain even if that DB has disappeared */
            if !oldest_datname.is_null() {
                ereport!(
                    WARNING,
                    errmsg!(
                        "database \"%s\" must be vacuumed within %u transactions",
                        oldest_datname,
                        xidWrapLimit.wrapping_sub(xid)
                    ),
                    errdetail!(
                        "Approximately %.2f%% of transaction ID space remains before wraparound.",
                        xidWrapLimit.wrapping_sub(xid) as c_double
                            / ((MaxTransactionId / 2) as c_double)
                            * 100 as c_double
                    ),
                    errhint!(
                        "To avoid transaction ID assignment failures, execute a database-wide VACUUM in that database.\nYou might also need to commit or roll back old prepared transactions, or drop stale replication slots."
                    )
                );
            } else {
                ereport!(
                    WARNING,
                    errmsg!(
                        "database with OID %u must be vacuumed within %u transactions",
                        oldest_datoid,
                        xidWrapLimit.wrapping_sub(xid)
                    ),
                    errdetail!(
                        "Approximately %.2f%% of transaction ID space remains before wraparound.",
                        xidWrapLimit.wrapping_sub(xid) as c_double
                            / ((MaxTransactionId / 2) as c_double)
                            * 100 as c_double
                    ),
                    errhint!(
                        "To avoid transaction ID assignment failures, execute a database-wide VACUUM in that database.\nYou might also need to commit or roll back old prepared transactions, or drop stale replication slots."
                    )
                );
            }
        }

        /* Re-acquire lock and start over */
        LWLockAcquire(XidGenLock(), LW_EXCLUSIVE);
        full_xid = (*TransamVariables).nextXid;
        xid = XidFromFullTransactionId(full_xid);
    }

    /*
     * If we are allocating the first XID of a new page of the commit log,
     * zero out that commit-log page before returning. We must do this while
     * holding XidGenLock, else another xact could acquire and commit a later
     * XID before we zero the page.  Fortunately, a page of the commit log
     * holds 32K or more transactions, so we don't have to do this very often.
     *
     * Extend pg_subtrans and pg_commit_ts too.
     */
    ExtendCLOG(xid);
    ExtendCommitTs(xid);
    ExtendSUBTRANS(xid);

    /*
     * Now advance the nextXid counter.  This must not happen until after we
     * have successfully completed ExtendCLOG() --- if that routine fails, we
     * want the next incoming transaction to try it again.  We cannot assign
     * more XIDs until there is CLOG space for them.
     */
    FullTransactionIdAdvance(&raw mut (*TransamVariables).nextXid);

    /*
     * We must store the new XID into the shared ProcArray before releasing
     * XidGenLock.  This ensures that every active XID older than
     * latestCompletedXid is present in the ProcArray, which is essential for
     * correct OldestXmin tracking; see src/backend/access/transam/README.
     *
     * Note that readers of ProcGlobal->xids/PGPROC->xid should be careful to
     * fetch the value for each proc only once, rather than assume they can
     * read a value multiple times and get the same answer each time.  Note we
     * are assuming that TransactionId and int fetch/store are atomic.
     *
     * The same comments apply to the subxact xid count and overflow fields.
     *
     * Use of a write barrier prevents dangerous code rearrangement in this
     * function; other backends could otherwise e.g. be examining my subxids
     * info concurrently, and we don't want them to see an invalid
     * intermediate state, such as an incremented nxids before the array entry
     * is filled.
     *
     * Other processes that read nxids should do so before reading xids
     * elements with a pg_read_barrier() in between, so that they can be sure
     * not to read an uninitialized array element; see
     * src/backend/storage/lmgr/README.barrier.
     *
     * If there's no room to fit a subtransaction XID into PGPROC, set the
     * cache-overflowed flag instead.  This forces readers to look in
     * pg_subtrans to map subtransaction XIDs up to top-level XIDs. There is a
     * race-condition window, in that the new XID will not appear as running
     * until its parent link has been placed into pg_subtrans. However, that
     * will happen before anyone could possibly have a reason to inquire about
     * the status of the XID, so it seems OK.  (Snapshots taken during this
     * window *will* include the parent XID, so they will deliver the correct
     * answer later on when someone does have a reason to inquire.)
     */
    if !isSubXact {
        Assert!(
            (*(*ProcGlobal)
                .subxidStates
                .offset((*MyProc).pgxactoff as isize))
            .count
                == 0
        );
        Assert!(
            !(*(*ProcGlobal)
                .subxidStates
                .offset((*MyProc).pgxactoff as isize))
            .overflowed
        );
        Assert!((*MyProc).subxidStatus.count == 0);
        Assert!(!(*MyProc).subxidStatus.overflowed);

        /* LWLockRelease acts as barrier */
        (*MyProc).xid = xid;
        *(*ProcGlobal).xids.offset((*MyProc).pgxactoff as isize) = xid;
    } else {
        let substat: *mut XidCacheStatus = (*ProcGlobal)
            .subxidStates
            .offset((*MyProc).pgxactoff as isize);
        /* the uint8 count is promoted to int */
        let nxids: c_int = (*MyProc).subxidStatus.count as c_int;

        Assert!((*substat).count == (*MyProc).subxidStatus.count);
        Assert!((*substat).overflowed == (*MyProc).subxidStatus.overflowed);

        if nxids < PGPROC_MAX_CACHED_SUBXIDS {
            /* MyProc->subxids.xids[nxids]: nxids is 0 to 63 here */
            *(&raw mut (*MyProc).subxids.xids)
                .cast::<TransactionId>()
                .offset(nxids as isize) = xid;
            pg_write_barrier();
            /*
             * MyProc->subxidStatus.count = substat->count = nxids + 1;
             *
             * nxids + 1 (at most 64) is converted to the uint8 field, and
             * the value of that assignment is stored in MyProc's.  The
             * stores are in the order the compiled C makes them: substat
             * first, then MyProc.
             */
            let count: uint8 = (nxids + 1) as uint8;

            (*substat).count = count;
            (*MyProc).subxidStatus.count = count;
        } else {
            /* MyProc->subxidStatus.overflowed = substat->overflowed = true; */
            (*substat).overflowed = true;
            (*MyProc).subxidStatus.overflowed = true;
        }
    }

    LWLockRelease(XidGenLock());

    full_xid
}

/*
 * Read nextXid but don't allocate it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReadNextFullTransactionId() -> FullTransactionId {
    let fullXid: FullTransactionId;

    LWLockAcquire(XidGenLock(), LW_SHARED);
    fullXid = (*TransamVariables).nextXid;
    LWLockRelease(XidGenLock());

    fullXid
}

/*
 * Advance nextXid to the value after a given xid.  The epoch is inferred.
 * This must only be called during recovery or from two-phase start-up code.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AdvanceNextFullTransactionIdPastXid(mut xid: TransactionId) {
    let newNextFullXid: FullTransactionId;
    let next_xid: TransactionId;
    let mut epoch: uint32;

    /*
     * It is safe to read nextXid without a lock, because this is only called
     * from the startup process or single-process mode, meaning that no other
     * process can modify it.
     */
    Assert!(AmStartupProcess() || !IsUnderPostmaster);

    /* Fast return if this isn't an xid high enough to move the needle. */
    next_xid = XidFromFullTransactionId((*TransamVariables).nextXid);
    if !TransactionIdFollowsOrEquals(xid, next_xid) {
        return;
    }

    /*
     * Compute the FullTransactionId that comes after the given xid.  To do
     * this, we preserve the existing epoch, but detect when we've wrapped
     * into a new epoch.  This is necessary because WAL records and 2PC state
     * currently contain 32 bit xids.  The wrap logic is safe in those cases
     * because the span of active xids cannot exceed one epoch at any given
     * point in the WAL stream.
     */
    TransactionIdAdvance(&raw mut xid);
    epoch = EpochFromFullTransactionId((*TransamVariables).nextXid);
    if xid < next_xid {
        /* unlikely() */
        epoch = epoch.wrapping_add(1);
    }
    newNextFullXid = FullTransactionIdFromEpochAndXid(epoch, xid);

    /*
     * We still need to take a lock to modify the value when there are
     * concurrent readers.
     */
    LWLockAcquire(XidGenLock(), LW_EXCLUSIVE);
    (*TransamVariables).nextXid = newNextFullXid;
    LWLockRelease(XidGenLock());
}

/*
 * Advance the cluster-wide value for the oldest valid clog entry.
 *
 * We must acquire XactTruncationLock to advance the oldestClogXid. It's not
 * necessary to hold the lock during the actual clog truncation, only when we
 * advance the limit, as code looking up arbitrary xids is required to hold
 * XactTruncationLock from when it tests oldestClogXid through to when it
 * completes the clog lookup.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AdvanceOldestClogXid(oldest_datfrozenxid: TransactionId) {
    LWLockAcquire(XactTruncationLock(), LW_EXCLUSIVE);
    if TransactionIdPrecedes((*TransamVariables).oldestClogXid, oldest_datfrozenxid) {
        (*TransamVariables).oldestClogXid = oldest_datfrozenxid;
    }
    LWLockRelease(XactTruncationLock());
}

/*
 * Determine the last safe XID to allocate using the currently oldest
 * datfrozenxid (ie, the oldest XID that might exist in any database
 * of our cluster), and the OID of the (or a) database with that value.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetTransactionIdLimit(
    oldest_datfrozenxid: TransactionId,
    oldest_datoid: Oid,
) {
    pg_func!(SetTransactionIdLimit);
    let mut xidVacLimit: TransactionId;
    let mut xidWarnLimit: TransactionId;
    let mut xidStopLimit: TransactionId;
    let mut xidWrapLimit: TransactionId;
    let curXid: TransactionId;

    Assert!(TransactionIdIsNormal(oldest_datfrozenxid));

    /*
     * The place where we actually get into deep trouble is halfway around
     * from the oldest potentially-existing XID.  (This calculation is
     * probably off by one or two counts, because the special XIDs reduce the
     * size of the loop a little bit.  But we throw in plenty of slop below,
     * so it doesn't matter.)
     */
    xidWrapLimit = oldest_datfrozenxid.wrapping_add(MaxTransactionId >> 1);
    if xidWrapLimit < FirstNormalTransactionId {
        xidWrapLimit = xidWrapLimit.wrapping_add(FirstNormalTransactionId);
    }

    /*
     * We'll refuse to continue assigning XIDs in interactive mode once we get
     * within 3M transactions of data loss.  This leaves lots of room for the
     * DBA to fool around fixing things in a standalone backend, while not
     * being significant compared to total XID space. (VACUUM requires an XID
     * if it truncates at wal_level!=minimal.  "VACUUM (ANALYZE)", which a DBA
     * might do by reflex, assigns an XID.  Hence, we had better be sure
     * there's lots of XIDs left...)  Also, at default BLCKSZ, this leaves two
     * completely-idle segments.  In the event of edge-case bugs involving
     * page or segment arithmetic, idle segments render the bugs unreachable
     * outside of single-user mode.
     */
    /* (the int constant is converted to TransactionId) */
    xidStopLimit = xidWrapLimit.wrapping_sub(3000000 as TransactionId);
    if xidStopLimit < FirstNormalTransactionId {
        xidStopLimit = xidStopLimit.wrapping_sub(FirstNormalTransactionId);
    }

    /*
     * We'll start complaining loudly when we get within 100M transactions of
     * data loss.  This is kind of arbitrary, but if you let your gas gauge
     * get down to 5% of full, would you be looking for the next gas station?
     * We need to be fairly liberal about this number because there are lots
     * of scenarios where most transactions are done by automatic clients that
     * won't pay attention to warnings.  (No, we're not gonna make this
     * configurable.  If you know enough to configure it, you know enough to
     * not get in this kind of trouble in the first place.)
     */
    xidWarnLimit = xidWrapLimit.wrapping_sub(100000000 as TransactionId);
    if xidWarnLimit < FirstNormalTransactionId {
        xidWarnLimit = xidWarnLimit.wrapping_sub(FirstNormalTransactionId);
    }

    /*
     * We'll start trying to force autovacuums when oldest_datfrozenxid gets
     * to be more than autovacuum_freeze_max_age transactions old.
     *
     * Note: guc.c ensures that autovacuum_freeze_max_age is in a sane range,
     * so that xidVacLimit will be well before xidWarnLimit.
     *
     * Note: autovacuum_freeze_max_age is a PGC_POSTMASTER parameter so that
     * we don't have to worry about dealing with on-the-fly changes in its
     * value.  It doesn't look practical to update shared state from a GUC
     * assign hook (too many processes would try to execute the hook,
     * resulting in race conditions as well as crashes of those not connected
     * to shared memory).  Perhaps this can be improved someday.  See also
     * SetMultiXactIdLimit.
     */
    /* (the int GUC is converted to TransactionId) */
    xidVacLimit = oldest_datfrozenxid.wrapping_add(autovacuum_freeze_max_age as TransactionId);
    if xidVacLimit < FirstNormalTransactionId {
        xidVacLimit = xidVacLimit.wrapping_add(FirstNormalTransactionId);
    }

    /* Grab lock for just long enough to set the new limit values */
    LWLockAcquire(XidGenLock(), LW_EXCLUSIVE);
    (*TransamVariables).oldestXid = oldest_datfrozenxid;
    (*TransamVariables).xidVacLimit = xidVacLimit;
    (*TransamVariables).xidWarnLimit = xidWarnLimit;
    (*TransamVariables).xidStopLimit = xidStopLimit;
    (*TransamVariables).xidWrapLimit = xidWrapLimit;
    (*TransamVariables).oldestXidDB = oldest_datoid;
    curXid = XidFromFullTransactionId((*TransamVariables).nextXid);
    LWLockRelease(XidGenLock());

    /* Log the info */
    ereport!(
        DEBUG1,
        errmsg_internal!(
            "transaction ID wrap limit is %u, limited by database with OID %u",
            xidWrapLimit,
            oldest_datoid
        )
    );

    /*
     * If past the autovacuum force point, immediately signal an autovac
     * request.  The reason for this is that autovac only processes one
     * database per invocation.  Once it's finished cleaning up the oldest
     * database, it'll call here, and we'll signal the postmaster to start
     * another iteration immediately if there are still any old databases.
     */
    if TransactionIdFollowsOrEquals(curXid, xidVacLimit) && IsUnderPostmaster && !InRecovery {
        SendPostmasterSignal(PMSIGNAL_START_AUTOVAC_LAUNCHER);
    }

    /* Give an immediate warning if past the wrap warn point */
    if TransactionIdFollowsOrEquals(curXid, xidWarnLimit) && !InRecovery {
        let oldest_datname: *mut c_char;

        /*
         * We can be called when not inside a transaction, for example during
         * StartupXLOG().  In such a case we cannot do database access, so we
         * must just report the oldest DB's OID.
         *
         * Note: it's also possible that get_database_name fails and returns
         * NULL, for example because the database just got dropped.  We'll
         * still warn, even though the warning might now be unnecessary.
         */
        if IsTransactionState() {
            oldest_datname = get_database_name(oldest_datoid);
        } else {
            oldest_datname = null_mut();
        }

        if !oldest_datname.is_null() {
            ereport!(
                WARNING,
                errmsg!(
                    "database \"%s\" must be vacuumed within %u transactions",
                    oldest_datname,
                    xidWrapLimit.wrapping_sub(curXid)
                ),
                errdetail!(
                    "Approximately %.2f%% of transaction ID space remains before wraparound.",
                    xidWrapLimit.wrapping_sub(curXid) as c_double
                        / ((MaxTransactionId / 2) as c_double)
                        * 100 as c_double
                ),
                errhint!(
                    "To avoid transaction ID assignment failures, execute a database-wide VACUUM in that database.\nYou might also need to commit or roll back old prepared transactions, or drop stale replication slots."
                )
            );
        } else {
            ereport!(
                WARNING,
                errmsg!(
                    "database with OID %u must be vacuumed within %u transactions",
                    oldest_datoid,
                    xidWrapLimit.wrapping_sub(curXid)
                ),
                errdetail!(
                    "Approximately %.2f%% of transaction ID space remains before wraparound.",
                    xidWrapLimit.wrapping_sub(curXid) as c_double
                        / ((MaxTransactionId / 2) as c_double)
                        * 100 as c_double
                ),
                errhint!(
                    "To avoid transaction ID assignment failures, execute a database-wide VACUUM in that database.\nYou might also need to commit or roll back old prepared transactions, or drop stale replication slots."
                )
            );
        }
    }
}

/*
 * ForceTransactionIdLimitUpdate -- does the XID wrap-limit data need updating?
 *
 * We primarily check whether oldestXidDB is valid.  The cases we have in
 * mind are that that database was dropped, or the field was reset to zero
 * by pg_resetwal.  In either case we should force recalculation of the
 * wrap limit.  Also do it if oldestXid is old enough to be forcing
 * autovacuums or other actions; this ensures we update our state as soon
 * as possible once extra overhead is being incurred.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ForceTransactionIdLimitUpdate() -> bool {
    let nextXid: TransactionId;
    let xidVacLimit: TransactionId;
    let oldestXid: TransactionId;
    let oldestXidDB: Oid;

    /* Locking is probably not really necessary, but let's be careful */
    LWLockAcquire(XidGenLock(), LW_SHARED);
    nextXid = XidFromFullTransactionId((*TransamVariables).nextXid);
    xidVacLimit = (*TransamVariables).xidVacLimit;
    oldestXid = (*TransamVariables).oldestXid;
    oldestXidDB = (*TransamVariables).oldestXidDB;
    LWLockRelease(XidGenLock());

    if !TransactionIdIsNormal(oldestXid) {
        return true; /* shouldn't happen, but just in case */
    }
    if !TransactionIdIsValid(xidVacLimit) {
        return true; /* this shouldn't happen anymore either */
    }
    if TransactionIdFollowsOrEquals(nextXid, xidVacLimit) {
        return true; /* past xidVacLimit, don't delay updating */
    }
    if !SearchSysCacheExists1(DATABASEOID, ObjectIdGetDatum(oldestXidDB)) {
        return true; /* could happen, per comments above */
    }
    false
}

/*
 * GetNewObjectId -- allocate a new OID
 *
 * OIDs are generated by a cluster-wide counter.  Since they are only 32 bits
 * wide, counter wraparound will occur eventually, and therefore it is unwise
 * to assume they are unique unless precautions are taken to make them so.
 * Hence, this routine should generally not be used directly.  The only direct
 * callers should be GetNewOidWithIndex() and GetNewRelFileNumber() in
 * catalog/catalog.c.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetNewObjectId() -> Oid {
    pg_func!(GetNewObjectId);
    let result: Oid;

    /* safety check, we should never get this far in a HS standby */
    if RecoveryInProgress() {
        elog!(ERROR, "cannot assign OIDs during recovery");
    }

    LWLockAcquire(OidGenLock(), LW_EXCLUSIVE);

    /*
     * Check for wraparound of the OID counter.  We *must* not return 0
     * (InvalidOid), and in normal operation we mustn't return anything below
     * FirstNormalObjectId since that range is reserved for initdb (see
     * IsCatalogRelationOid()).  Note we are relying on unsigned comparison.
     *
     * During initdb, we start the OID generator at FirstGenbkiObjectId, so we
     * only wrap if before that point when in bootstrap or standalone mode.
     * The first time through this routine after normal postmaster start, the
     * counter will be forced up to FirstNormalObjectId.  This mechanism
     * leaves the OIDs between FirstGenbkiObjectId and FirstNormalObjectId
     * available for automatic assignment during initdb, while ensuring they
     * will never conflict with user-assigned OIDs.
     */
    if (*TransamVariables).nextOid < (FirstNormalObjectId as Oid) {
        if IsPostmasterEnvironment {
            /* wraparound, or first post-initdb assignment, in normal mode */
            (*TransamVariables).nextOid = FirstNormalObjectId as Oid;
            (*TransamVariables).oidCount = 0;
        } else {
            /* we may be bootstrapping, so don't enforce the full range */
            if (*TransamVariables).nextOid < (FirstGenbkiObjectId as Oid) {
                /* wraparound in standalone mode (unlikely but possible) */
                (*TransamVariables).nextOid = FirstNormalObjectId as Oid;
                (*TransamVariables).oidCount = 0;
            }
        }
    }

    /* If we run out of logged for use oids then we must log more */
    if (*TransamVariables).oidCount == 0 {
        /* (the int constant is converted to Oid; the sum wraps) */
        XLogPutNextOid(
            (*TransamVariables)
                .nextOid
                .wrapping_add(VAR_OID_PREFETCH as Oid),
        );
        (*TransamVariables).oidCount = VAR_OID_PREFETCH as uint32;
    }

    result = (*TransamVariables).nextOid;

    (*TransamVariables).nextOid = (*TransamVariables).nextOid.wrapping_add(1);
    (*TransamVariables).oidCount = (*TransamVariables).oidCount.wrapping_sub(1);

    LWLockRelease(OidGenLock());

    result
}

/*
 * SetNextObjectId
 *
 * This may only be called during initdb; it advances the OID counter
 * to the specified value.
 */
unsafe fn SetNextObjectId(nextOid: Oid) {
    pg_func!(SetNextObjectId);

    /* Safety check, this is only allowable during initdb */
    if IsPostmasterEnvironment {
        elog!(ERROR, "cannot advance OID counter anymore");
    }

    /* Taking the lock is, therefore, just pro forma; but do it anyway */
    LWLockAcquire(OidGenLock(), LW_EXCLUSIVE);

    if (*TransamVariables).nextOid > nextOid {
        elog!(
            ERROR,
            "too late to advance OID counter to %u, it is now %u",
            nextOid,
            (*TransamVariables).nextOid
        );
    }

    (*TransamVariables).nextOid = nextOid;
    (*TransamVariables).oidCount = 0;

    LWLockRelease(OidGenLock());
}

/*
 * StopGeneratingPinnedObjectIds
 *
 * This is called once during initdb to force the OID counter up to
 * FirstUnpinnedObjectId.  This supports letting initdb's post-bootstrap
 * processing create some pinned objects early on.  Once it's done doing
 * so, it calls this (via pg_stop_making_pinned_objects()) so that the
 * remaining objects it makes will be considered un-pinned.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StopGeneratingPinnedObjectIds() {
    /* (the int constant is converted to the Oid parameter) */
    SetNextObjectId(FirstUnpinnedObjectId as Oid);
}

/* #ifdef USE_ASSERT_CHECKING */

/*
 * Assert that xid is between [oldestXid, nextXid], which is the range we
 * expect XIDs coming from tables etc to be in.
 *
 * As TransamVariables->oldestXid could change just after this call without
 * further precautions, and as a wrapped-around xid could again fall within
 * the valid range, this assertion can only detect if something is definitely
 * wrong, but not establish correctness.
 *
 * This intentionally does not expose a return value, to avoid code being
 * introduced that depends on the return value.
 */
#[cfg(USE_ASSERT_CHECKING)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AssertTransactionIdInAllowableRange(xid: TransactionId) {
    let oldest_xid: TransactionId;
    let next_xid: TransactionId;

    Assert!(TransactionIdIsValid(xid));

    /* we may see bootstrap / frozen */
    if !TransactionIdIsNormal(xid) {
        return;
    }

    /*
     * We can't acquire XidGenLock, as this may be called with XidGenLock
     * already held (or with other locks that don't allow XidGenLock to be
     * nested). That's ok for our purposes though, since we already rely on
     * 32bit reads to be atomic. While nextXid is 64 bit, we only look at the
     * lower 32bit, so a skewed read doesn't hurt.
     *
     * There's no increased danger of falling outside [oldest, next] by
     * accessing them without a lock. xid needs to have been created with
     * GetNewTransactionId() in the originating session, and the locks there
     * pair with the memory barrier below.  We do however accept xid to be <=
     * to next_xid, instead of just <, as xid could be from the procarray,
     * before we see the updated nextXid value.
     */
    pg_memory_barrier();
    oldest_xid = (*TransamVariables).oldestXid;
    next_xid = XidFromFullTransactionId((*TransamVariables).nextXid);

    Assert!(
        TransactionIdFollowsOrEquals(xid, oldest_xid)
            || TransactionIdPrecedesOrEquals(xid, next_xid)
    );
}
/* #endif */
