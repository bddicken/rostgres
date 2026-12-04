/*-------------------------------------------------------------------------
 *
 * snapbuild.rs
 *
 *	  Infrastructure for building historic catalog snapshots based on contents
 *	  of the WAL, for the purpose of decoding heapam.c style values in the
 *	  WAL.
 *
 * NOTES:
 *
 * We build snapshots which can *only* be used to read catalog contents and we
 * do so by reading and interpreting the WAL stream. The aim is to build a
 * snapshot that behaves the same as a freshly taken MVCC snapshot would have
 * at the time the XLogRecord was generated.
 *
 * To build the snapshots we reuse the infrastructure built for Hot
 * Standby. The in-memory snapshots we build look different than HS' because
 * we have different needs. To successfully decode data from the WAL we only
 * need to access catalog tables and (sys|rel|cat)cache, not the actual user
 * tables since the data we decode is wholly contained in the WAL
 * records. Also, our snapshots need to be different in comparison to normal
 * MVCC ones because in contrast to those we cannot fully rely on the clog and
 * pg_subtrans for information about committed transactions because they might
 * commit in the future from the POV of the WAL entry we're currently
 * decoding. This definition has the advantage that we only need to prevent
 * removal of catalog rows, while normal table's rows can still be
 * removed. This is achieved by using the replication slot mechanism.
 *
 * As the percentage of transactions modifying the catalog normally is fairly
 * small in comparisons to ones only manipulating user data, we keep track of
 * the committed catalog modifying ones inside [xmin, xmax) instead of keeping
 * track of all running transactions like it's done in a normal snapshot. Note
 * that we're generally only looking at transactions that have acquired an
 * xid. That is we keep a list of transactions between snapshot->(xmin, xmax)
 * that we consider committed, everything else is considered aborted/in
 * progress. That also allows us not to care about subtransactions before they
 * have committed which means this module, in contrast to HS, doesn't have to
 * care about suboverflowed subtransactions and similar.
 *
 * One complexity of doing this is that to e.g. handle mixed DDL/DML
 * transactions we need Snapshots that see intermediate versions of the
 * catalog in a transaction. During normal operation this is achieved by using
 * CommandIds/cmin/cmax. The problem with that however is that for space
 * efficiency reasons, the cmin and cmax are not included in WAL records. We
 * cannot read the cmin/cmax from the tuple itself, either, because it is
 * reset on crash recovery. Even if we could, we could not decode combocids
 * which are only tracked in the original backend's memory. To work around
 * that, heapam writes an extra WAL record (XLOG_HEAP2_NEW_CID) every time a
 * catalog row is modified, which includes the cmin and cmax of the
 * tuple. During decoding, we insert the ctid->(cmin,cmax) mappings into the
 * reorder buffer, and use them at visibility checks instead of the cmin/cmax
 * on the tuple itself. Check the reorderbuffer.c's comment above
 * ResolveCminCmaxDuringDecoding() for details.
 *
 * To facilitate all this we need our own visibility routine, as the normal
 * ones are optimized for different usecases.
 *
 * To replace the normal catalog snapshots with decoding ones use the
 * SetupHistoricSnapshot() and TeardownHistoricSnapshot() functions.
 *
 *
 *
 * The snapbuild machinery is starting up in several stages, as illustrated
 * by the following graph describing the SnapBuild->state transitions:
 *
 *		   +-------------------------+
 *	  +----|		 START			 |-------------+
 *	  |    +-------------------------+			   |
 *	  |					|						   |
 *	  |					|						   |
 *	  |		   running_xacts #1					   |
 *	  |					|						   |
 *	  |					|						   |
 *	  |					v						   |
 *	  |    +-------------------------+			   v
 *	  |    |   BUILDING_SNAPSHOT	 |------------>|
 *	  |    +-------------------------+			   |
 *	  |					|						   |
 *	  |					|						   |
 *	  | running_xacts #2, xacts from #1 finished   |
 *	  |					|						   |
 *	  |					|						   |
 *	  |					v						   |
 *	  |    +-------------------------+			   v
 *	  |    |	   FULL_SNAPSHOT	 |------------>|
 *	  |    +-------------------------+			   |
 *	  |					|						   |
 * running_xacts		|					   saved snapshot
 * with zero xacts		|				  at running_xacts's lsn
 *	  |					|						   |
 *	  | running_xacts with xacts from #2 finished  |
 *	  |					|						   |
 *	  |					v						   |
 *	  |    +-------------------------+			   |
 *	  +--->|SNAPBUILD_CONSISTENT	 |<------------+
 *		   +-------------------------+
 *
 * Initially the machinery is in the START stage. When an xl_running_xacts
 * record is read that is sufficiently new (above the safe xmin horizon),
 * there's a state transition. If there were no running xacts when the
 * xl_running_xacts record was generated, we'll directly go into CONSISTENT
 * state, otherwise we'll switch to the BUILDING_SNAPSHOT state. Having a full
 * snapshot means that all transactions that start henceforth can be decoded
 * in their entirety, but transactions that started previously can't. In
 * FULL_SNAPSHOT we'll switch into CONSISTENT once all those previously
 * running transactions have committed or aborted.
 *
 * Only transactions that commit after CONSISTENT state has been reached will
 * be replayed, even though they might have started while still in
 * FULL_SNAPSHOT. That ensures that we'll reach a point where no previous
 * changes has been exported, but all the following ones will be. That point
 * is a convenient point to initialize replication from, which is why we
 * export a snapshot at that point, which *can* be used to read normal data.
 *
 * Copyright (c) 2012-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/replication/logical/snapbuild.rs
 *
 * Ported from snapbuild.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, offset_of, size_of, size_of_val, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{ENOENT, ENOSPC, bsearch, errno, memcpy, memmove, sscanf, strcmp};
use pg_sys::*;

pg_check_decl!(AllocateSnapshotBuilder(_, _, _, _, _, _));
pg_check_decl!(FreeSnapshotBuilder(_));
pg_check_decl!(SnapBuildCurrentState(_));
pg_check_decl!(SnapBuildGetTwoPhaseAt(_));
pg_check_decl!(SnapBuildSetTwoPhaseAt(_, _));
pg_check_decl!(SnapBuildXactNeedsSkip(_, _));
pg_check_decl!(SnapBuildSnapDecRefcount(_));
pg_check_decl!(SnapBuildInitialSnapshot(_));
pg_check_decl!(SnapBuildExportSnapshot(_));
pg_check_decl!(SnapBuildGetOrBuildSnapshot(_));
pg_check_decl!(SnapBuildClearExportedSnapshot());
pg_check_decl!(SnapBuildResetExportedSnapshotState());
pg_check_decl!(SnapBuildProcessChange(_, _, _));
pg_check_decl!(SnapBuildProcessNewCid(_, _, _, _));
pg_check_decl!(SnapBuildCommitTxn(_, _, _, _, _, _));
pg_check_decl!(SnapBuildProcessRunningXacts(_, _, _));
pg_check_decl!(SnapBuildSerializationPoint(_, _));
pg_check_decl!(SnapBuildRestoreSnapshot(_, _, _, _));
pg_check_decl!(CheckPointSnapBuild());
pg_check_decl!(SnapBuildSnapshotExists(_));

/*
 * Starting a transaction -- which we need to do while exporting a snapshot --
 * removes knowledge about the previously used resowner, so we save it here.
 */
static mut SavedResourceOwnerDuringExport: ResourceOwner = null_mut();
static mut ExportInProgress: bool = false;

/* ->committed and ->catchange manipulation */
/* static void SnapBuildPurgeOlderTxn(SnapBuild *builder); */

/* snapshot building/manipulation/distribution functions */
/* static Snapshot SnapBuildBuildSnapshot(SnapBuild *builder); */

/* static void SnapBuildFreeSnapshot(Snapshot snap); */

/* static void SnapBuildSnapIncRefcount(Snapshot snap); */

/* static void SnapBuildDistributeSnapshotAndInval(SnapBuild *builder, XLogRecPtr lsn, TransactionId xid); */

/* static inline bool SnapBuildXidHasCatalogChanges(SnapBuild *builder, TransactionId xid,
uint32 xinfo); */

/* xlog reading helper functions for SnapBuildProcessRunningXacts */
/* static bool SnapBuildFindSnapshot(SnapBuild *builder, XLogRecPtr lsn,
xl_running_xacts *running); */
/* static void SnapBuildWaitSnapshot(xl_running_xacts *running, TransactionId cutoff); */

/* serialization functions */
/* static void SnapBuildSerialize(SnapBuild *builder, XLogRecPtr lsn); */
/* static bool SnapBuildRestore(SnapBuild *builder, XLogRecPtr lsn); */
/* static void SnapBuildRestoreContents(int fd, void *dest, Size size, const char *path); */

/*
 * Allocate a new snapshot builder.
 *
 * xmin_horizon is the xid >= which we can be sure no catalog rows have been
 * removed, start_lsn is the LSN >= we want to replay commits.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AllocateSnapshotBuilder(
    reorder: *mut ReorderBuffer,
    xmin_horizon: TransactionId,
    start_lsn: XLogRecPtr,
    need_full_snapshot: bool,
    in_slot_creation: bool,
    two_phase_at: XLogRecPtr,
) -> *mut SnapBuild {
    let context: MemoryContext;
    let oldcontext: MemoryContext;
    let builder: *mut SnapBuild;

    /* allocate memory in own context, to have better accountability */
    context = AllocSetContextCreate(
        CurrentMemoryContext,
        c"snapshot builder context",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    oldcontext = MemoryContextSwitchTo(context);

    builder = palloc0_object::<SnapBuild>();

    (*builder).state = SNAPBUILD_START;
    (*builder).context = context;
    (*builder).reorder = reorder;
    /* Other struct members initialized by zeroing via palloc0 above */

    (*builder).committed.xcnt = 0;
    (*builder).committed.xcnt_space = 128; /* arbitrary number */
    (*builder).committed.xip = palloc0_array::<TransactionId>((*builder).committed.xcnt_space);
    (*builder).committed.includes_all_transactions = true;

    (*builder).catchange.xcnt = 0;
    (*builder).catchange.xip = null_mut();

    (*builder).initial_xmin_horizon = xmin_horizon;
    (*builder).start_decoding_at = start_lsn;
    (*builder).in_slot_creation = in_slot_creation;
    (*builder).building_full_snapshot = need_full_snapshot;
    (*builder).two_phase_at = two_phase_at;

    MemoryContextSwitchTo(oldcontext);

    builder
}

/*
 * Free a snapshot builder.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FreeSnapshotBuilder(builder: *mut SnapBuild) {
    let context: MemoryContext = (*builder).context;

    /* free snapshot explicitly, that contains some error checking */
    if !(*builder).snapshot.is_null() {
        SnapBuildSnapDecRefcount((*builder).snapshot);
        (*builder).snapshot = null_mut();
    }

    /* other resources are deallocated via memory context reset */
    MemoryContextDelete(context);
}

/*
 * Free an unreferenced snapshot that has previously been built by us.
 */
unsafe fn SnapBuildFreeSnapshot(snap: Snapshot) {
    pg_func!(SnapBuildFreeSnapshot);

    /* make sure we don't get passed an external snapshot */
    Assert!((*snap).snapshot_type == SNAPSHOT_HISTORIC_MVCC);

    /* make sure nobody modified our snapshot */
    Assert!((*snap).curcid == FirstCommandId);
    Assert!(!(*snap).suboverflowed);
    Assert!(!(*snap).takenDuringRecovery);
    Assert!((*snap).regd_count == 0);

    /* slightly more likely, so it's checked even without c-asserts */
    if (*snap).copied {
        elog!(ERROR, "cannot free a copied snapshot");
    }

    if (*snap).active_count != 0 {
        elog!(ERROR, "cannot free an active snapshot");
    }

    pfree(snap.cast::<c_void>());
}

/*
 * In which state of snapshot building are we?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SnapBuildCurrentState(builder: *mut SnapBuild) -> SnapBuildState {
    (*builder).state
}

/*
 * Return the LSN at which the two-phase decoding was first enabled.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SnapBuildGetTwoPhaseAt(builder: *mut SnapBuild) -> XLogRecPtr {
    (*builder).two_phase_at
}

/*
 * Set the LSN at which two-phase decoding is enabled.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SnapBuildSetTwoPhaseAt(builder: *mut SnapBuild, ptr: XLogRecPtr) {
    (*builder).two_phase_at = ptr;
}

/*
 * Should the contents of transaction ending at 'ptr' be decoded?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SnapBuildXactNeedsSkip(builder: *mut SnapBuild, ptr: XLogRecPtr) -> bool {
    ptr < (*builder).start_decoding_at
}

/*
 * Increase refcount of a snapshot.
 *
 * This is used when handing out a snapshot to some external resource or when
 * adding a Snapshot as builder->snapshot.
 */
unsafe fn SnapBuildSnapIncRefcount(snap: Snapshot) {
    /* (a uint32 counter: wraps in the C) */
    (*snap).active_count = (*snap).active_count.wrapping_add(1);
}

/*
 * Decrease refcount of a snapshot and free if the refcount reaches zero.
 *
 * Externally visible, so that external resources that have been handed an
 * IncRef'ed Snapshot can adjust its refcount easily.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SnapBuildSnapDecRefcount(snap: Snapshot) {
    pg_func!(SnapBuildSnapDecRefcount);

    /* make sure we don't get passed an external snapshot */
    Assert!((*snap).snapshot_type == SNAPSHOT_HISTORIC_MVCC);

    /* make sure nobody modified our snapshot */
    Assert!((*snap).curcid == FirstCommandId);
    Assert!(!(*snap).suboverflowed);
    Assert!(!(*snap).takenDuringRecovery);

    Assert!((*snap).regd_count == 0);

    Assert!((*snap).active_count > 0);

    /* slightly more likely, so it's checked even without casserts */
    if (*snap).copied {
        elog!(ERROR, "cannot free a copied snapshot");
    }

    /* (a uint32 counter: wraps in the C) */
    (*snap).active_count = (*snap).active_count.wrapping_sub(1);
    if (*snap).active_count == 0 {
        SnapBuildFreeSnapshot(snap);
    }
}

/*
 * Build a new snapshot, based on currently committed catalog-modifying
 * transactions.
 *
 * In-progress transactions with catalog access are *not* allowed to modify
 * these snapshots; they have to copy them and fill in appropriate ->curcid
 * and ->subxip/subxcnt values.
 *
 * Note that some of the transactions in the returned snapshot->xip might not
 * have finished committing yet (we saw their commit WAL records, but we don't
 * know if they've removed themselves from procarray).  Callers that want to
 * use the returned snapshot as an MVCC one must wait for this to happen; see
 * SnapBuildInitialSnapshot().
 */
unsafe fn SnapBuildBuildSnapshot(builder: *mut SnapBuild) -> Snapshot {
    let snapshot: Snapshot;
    let ssize: Size;

    Assert!((*builder).state >= SNAPBUILD_FULL_SNAPSHOT);

    /* (computed in size_t, as in the C) */
    #[allow(clippy::identity_op)] /* the C's `sizeof(TransactionId) * 1` */
    {
        ssize = size_of::<SnapshotData>()
            .wrapping_add(size_of::<TransactionId>().wrapping_mul((*builder).committed.xcnt))
            .wrapping_add(size_of::<TransactionId>() * 1 /* toplevel xid */);
    }

    snapshot = MemoryContextAllocZero((*builder).context, ssize).cast::<SnapshotData>();

    (*snapshot).snapshot_type = SNAPSHOT_HISTORIC_MVCC;

    /*
     * We misuse the original meaning of SnapshotData's xip and subxip fields
     * to make the more fitting for our needs.
     *
     * In the 'xip' array we store transactions that have to be treated as
     * committed. Since we will only ever look at tuples from transactions
     * that have modified the catalog it's more efficient to store those few
     * that exist between xmin and xmax (frequently there are none).
     *
     * Snapshots that are used in transactions that have modified the catalog
     * also use the 'subxip' array to store their toplevel xid and all the
     * subtransaction xids so we can recognize when we need to treat rows as
     * visible that are not in xip but still need to be visible. Subxip only
     * gets filled when the transaction is copied into the context of a
     * catalog modifying transaction since we otherwise share a snapshot
     * between transactions. As long as a txn hasn't modified the catalog it
     * doesn't need to treat any uncommitted rows as visible, so there is no
     * need for those xids.
     *
     * Both arrays are qsort'ed so that we can use bsearch() on them.
     */
    Assert!(TransactionIdIsNormal((*builder).xmin));
    Assert!(TransactionIdIsNormal((*builder).xmax));

    (*snapshot).xmin = (*builder).xmin;
    (*snapshot).xmax = (*builder).xmax;

    /* store all transactions to be treated as committed by this snapshot */
    (*snapshot).xip = snapshot
        .cast::<c_char>()
        .add(size_of::<SnapshotData>())
        .cast::<TransactionId>();
    /* (the size_t is converted to uint32) */
    (*snapshot).xcnt = (*builder).committed.xcnt as uint32;
    memcpy(
        (*snapshot).xip.cast::<c_void>(),
        (*builder).committed.xip.cast::<c_void>(),
        (*builder)
            .committed
            .xcnt
            .wrapping_mul(size_of::<TransactionId>()),
    );

    /* sort so we can bsearch() */
    /* (the uint32 count is converted to size_t) */
    qsort(
        (*snapshot).xip,
        (*snapshot).xcnt as usize,
        size_of::<TransactionId>(),
        xidComparator,
    );

    /*
     * Initially, subxip is empty, i.e. it's a snapshot to be used by
     * transactions that don't modify the catalog. Will be filled by
     * ReorderBufferCopySnap() if necessary.
     */
    (*snapshot).subxcnt = 0;
    (*snapshot).subxip = null_mut();

    (*snapshot).suboverflowed = false;
    (*snapshot).takenDuringRecovery = false;
    (*snapshot).copied = false;
    (*snapshot).curcid = FirstCommandId;
    (*snapshot).active_count = 0;
    (*snapshot).regd_count = 0;
    (*snapshot).snapXactCompletionCount = 0;

    snapshot
}

/*
 * Build the initial slot snapshot and convert it to a normal snapshot that
 * is understood by HeapTupleSatisfiesMVCC.
 *
 * The snapshot will be usable directly in current transaction or exported
 * for loading in different transaction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SnapBuildInitialSnapshot(builder: *mut SnapBuild) -> Snapshot {
    pg_func!(SnapBuildInitialSnapshot);

    let snap: Snapshot;
    let mut xid: TransactionId;
    let safeXid: TransactionId;
    let newxip: *mut TransactionId;
    let mut newxcnt: c_int = 0;

    Assert!(XactIsoLevel == XACT_REPEATABLE_READ);
    Assert!((*builder).building_full_snapshot);

    /* don't allow older snapshots */
    InvalidateCatalogSnapshot(); /* about to overwrite MyProc->xmin */
    if HaveRegisteredOrActiveSnapshot() {
        elog!(
            ERROR,
            "cannot build an initial slot snapshot when snapshots exist"
        );
    }
    Assert!(!HistoricSnapshotActive());

    if (*builder).state != SNAPBUILD_CONSISTENT {
        elog!(
            ERROR,
            "cannot build an initial slot snapshot before reaching a consistent state"
        );
    }

    if !(*builder).committed.includes_all_transactions {
        elog!(
            ERROR,
            "cannot build an initial slot snapshot, not all transactions are monitored anymore"
        );
    }

    /* so we don't overwrite the existing value */
    if TransactionIdIsValid((*MyProc).xmin) {
        elog!(
            ERROR,
            "cannot build an initial slot snapshot when MyProc->xmin already is valid"
        );
    }

    snap = SnapBuildBuildSnapshot(builder);

    /*
     * Transactions appear in snap->xip as soon as their commit WAL records
     * are decoded, but that doesn't imply they can be considered committed in
     * a regular MVCC snapshot: that happens only when they remove themselves
     * from procarray.  Wait for this to happen; otherwise somebody using the
     * snapshot might set hint bits incorrectly.
     *
     * This is not needed during recovery, because the decoded commit record
     * has been replayed already.
     */
    if !RecoveryInProgress() {
        let running: RunningTransactions;

        running = GetRunningTransactionData();
        LWLockRelease(ProcArrayLock());
        LWLockRelease(XidGenLock());

        /*
         * Note we walk the array up to running->xcnt only, omitting this wait
         * for subtransactions: the subxacts are covered by their top-level
         * transaction already, there's no need for an additional wait.
         */
        let mut i: c_int = 0;
        while i < (*running).xcnt {
            let running_xid: TransactionId = *(*running).xids.offset(i as isize);

            /* (the uint32 count is converted to size_t) */
            if !bsearch(
                (&raw const running_xid).cast::<c_void>(),
                (*snap).xip.cast::<c_void>(),
                (*snap).xcnt as usize,
                size_of::<TransactionId>(),
                Some(xidComparator),
            )
            .is_null()
            {
                XactLockTableWait(running_xid, null_mut(), null_mut(), XLTW_None);
            }
            i += 1;
        }
    }

    /*
     * Building an initial snapshot is expensive and an unenforced xmin
     * horizon would have bad consequences, therefore always double-check that
     * the horizon is enforced.
     */
    LWLockAcquire(ProcArrayLock(), LW_SHARED);
    safeXid = GetOldestSafeDecodingTransactionId(false);
    LWLockRelease(ProcArrayLock());

    if TransactionIdFollows(safeXid, (*snap).xmin) {
        elog!(
            ERROR,
            "cannot build an initial slot snapshot as oldest safe xid %u follows snapshot's xmin %u",
            safeXid,
            (*snap).xmin
        );
    }

    /*
     * We know that snap->xmin is alive, enforced by the logical xmin
     * mechanism. Due to that we can do this without locks, we're only
     * changing our own value.
     */
    (*MyProc).xmin = (*snap).xmin;

    /* allocate in transaction context */
    /* (the int is converted to Size) */
    newxip = palloc_array::<TransactionId>(GetMaxSnapshotXidCount() as Size);

    /*
     * snapbuild.c builds transactions in an "inverted" manner, which means it
     * stores committed transactions in ->xip, not ones in progress. Build a
     * classical snapshot by marking all non-committed transactions as
     * in-progress. This can be expensive.
     */
    xid = (*snap).xmin;
    while NormalTransactionIdPrecedes(xid, (*snap).xmax) {
        let test: *mut c_void;

        /*
         * Check whether transaction committed using the decoding snapshot
         * meaning of ->xip.
         */
        /* (the uint32 count is converted to size_t) */
        test = bsearch(
            (&raw const xid).cast::<c_void>(),
            (*snap).xip.cast::<c_void>(),
            (*snap).xcnt as usize,
            size_of::<TransactionId>(),
            Some(xidComparator),
        );

        if test.is_null() {
            if newxcnt >= GetMaxSnapshotXidCount() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_T_R_SERIALIZATION_FAILURE),
                    errmsg!("initial slot snapshot too large")
                );
            }

            /* (newxcnt is below GetMaxSnapshotXidCount(), checked above) */
            *newxip.offset(newxcnt as isize) = xid;
            newxcnt += 1;
        }

        TransactionIdAdvance(&raw mut xid);
    }

    /* adjust remaining snapshot fields as needed */
    (*snap).snapshot_type = SNAPSHOT_MVCC;
    /* (the int is converted to uint32) */
    (*snap).xcnt = newxcnt as uint32;
    (*snap).xip = newxip;

    snap
}

/*
 * Export a snapshot so it can be set in another session with SET TRANSACTION
 * SNAPSHOT.
 *
 * For that we need to start a transaction in the current backend as the
 * importing side checks whether the source transaction is still open to make
 * sure the xmin horizon hasn't advanced since then.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SnapBuildExportSnapshot(builder: *mut SnapBuild) -> *const c_char {
    pg_func!(SnapBuildExportSnapshot);

    let snap: Snapshot;
    let snapname: *mut c_char;

    if IsTransactionOrTransactionBlock() {
        elog!(ERROR, "cannot export a snapshot from within a transaction");
    }

    if !SavedResourceOwnerDuringExport.is_null() {
        elog!(ERROR, "can only export one snapshot at a time");
    }

    SavedResourceOwnerDuringExport = CurrentResourceOwner;
    ExportInProgress = true;

    StartTransactionCommand();

    /* There doesn't seem to a nice API to set these */
    XactIsoLevel = XACT_REPEATABLE_READ;
    XactReadOnly = true;

    snap = SnapBuildInitialSnapshot(builder);

    /*
     * now that we've built a plain snapshot, make it active and use the
     * normal mechanisms for exporting it
     */
    snapname = ExportSnapshot(snap);

    ereport!(
        LOG,
        /* (the uint32 count is converted to unsigned long for n) */
        errmsg_plural!(
            "exported logical decoding snapshot: \"%s\" with %u transaction ID",
            "exported logical decoding snapshot: \"%s\" with %u transaction IDs",
            (*snap).xcnt as c_ulong,
            snapname,
            (*snap).xcnt
        )
    );
    snapname
}

/*
 * Ensure there is a snapshot and if not build one for current transaction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SnapBuildGetOrBuildSnapshot(builder: *mut SnapBuild) -> Snapshot {
    Assert!((*builder).state == SNAPBUILD_CONSISTENT);

    /* only build a new snapshot if we don't have a prebuilt one */
    if (*builder).snapshot.is_null() {
        (*builder).snapshot = SnapBuildBuildSnapshot(builder);
        /* increase refcount for the snapshot builder */
        SnapBuildSnapIncRefcount((*builder).snapshot);
    }

    (*builder).snapshot
}

/*
 * Reset a previously SnapBuildExportSnapshot()'ed snapshot if there is
 * any. Aborts the previously started transaction and resets the resource
 * owner back to its original value.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SnapBuildClearExportedSnapshot() {
    pg_func!(SnapBuildClearExportedSnapshot);

    let tmpResOwner: ResourceOwner;

    /* nothing exported, that is the usual case */
    if !ExportInProgress {
        return;
    }

    if !IsTransactionState() {
        elog!(
            ERROR,
            "clearing exported snapshot in wrong transaction state"
        );
    }

    /*
     * AbortCurrentTransaction() takes care of resetting the snapshot state,
     * so remember SavedResourceOwnerDuringExport.
     */
    tmpResOwner = SavedResourceOwnerDuringExport;

    /* make sure nothing could have ever happened */
    AbortCurrentTransaction();

    CurrentResourceOwner = tmpResOwner;
}

/*
 * Clear snapshot export state during transaction abort.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SnapBuildResetExportedSnapshotState() {
    SavedResourceOwnerDuringExport = null_mut();
    ExportInProgress = false;
}

/*
 * Handle the effects of a single heap change, appropriate to the current state
 * of the snapshot builder and returns whether changes made at (xid, lsn) can
 * be decoded.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SnapBuildProcessChange(
    builder: *mut SnapBuild,
    xid: TransactionId,
    lsn: XLogRecPtr,
) -> bool {
    /*
     * We can't handle data in transactions if we haven't built a snapshot
     * yet, so don't store them.
     */
    if (*builder).state < SNAPBUILD_FULL_SNAPSHOT {
        return false;
    }

    /*
     * No point in keeping track of changes in transactions that we don't have
     * enough information about to decode. This means that they started before
     * we got into the SNAPBUILD_FULL_SNAPSHOT state.
     */
    if (*builder).state < SNAPBUILD_CONSISTENT
        && TransactionIdPrecedes(xid, (*builder).next_phase_at)
    {
        return false;
    }

    /*
     * If the reorderbuffer doesn't yet have a snapshot, add one now, it will
     * be needed to decode the change we're currently processing.
     */
    if !ReorderBufferXidHasBaseSnapshot((*builder).reorder, xid) {
        /* only build a new snapshot if we don't have a prebuilt one */
        if (*builder).snapshot.is_null() {
            (*builder).snapshot = SnapBuildBuildSnapshot(builder);
            /* increase refcount for the snapshot builder */
            SnapBuildSnapIncRefcount((*builder).snapshot);
        }

        /*
         * Increase refcount for the transaction we're handing the snapshot
         * out to.
         */
        SnapBuildSnapIncRefcount((*builder).snapshot);
        ReorderBufferSetBaseSnapshot((*builder).reorder, xid, lsn, (*builder).snapshot);
    }

    true
}

/*
 * Do CommandId/combo CID handling after reading an xl_heap_new_cid record.
 * This implies that a transaction has done some form of write to system
 * catalogs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SnapBuildProcessNewCid(
    builder: *mut SnapBuild,
    xid: TransactionId,
    lsn: XLogRecPtr,
    xlrec: *mut xl_heap_new_cid,
) {
    pg_func!(SnapBuildProcessNewCid);

    let cid: CommandId;

    /*
     * we only log new_cid's if a catalog tuple was modified, so mark the
     * transaction as containing catalog modifications
     */
    ReorderBufferXidSetCatalogChanges((*builder).reorder, xid, lsn);

    ReorderBufferAddNewTupleCids(
        (*builder).reorder,
        (*xlrec).top_xid,
        xid,
        lsn,
        (*xlrec).target_locator,
        (*xlrec).target_tid,
        (*xlrec).cmin,
        (*xlrec).cmax,
        (*xlrec).combocid,
    );

    /* figure out new command id */
    if (*xlrec).cmin != InvalidCommandId && (*xlrec).cmax != InvalidCommandId {
        cid = Max((*xlrec).cmin, (*xlrec).cmax);
    } else if (*xlrec).cmax != InvalidCommandId {
        cid = (*xlrec).cmax;
    } else if (*xlrec).cmin != InvalidCommandId {
        cid = (*xlrec).cmin;
    } else {
        /* cid = InvalidCommandId; silence compiler */
        elog!(ERROR, "xl_heap_new_cid record without a valid CommandId");
    }

    /* (a CommandId from the record: uint32 arithmetic, wraps in the C) */
    ReorderBufferAddNewCommandId((*builder).reorder, xid, lsn, cid.wrapping_add(1));
}

/*
 * Add a new Snapshot and invalidation messages to all transactions we're
 * decoding that currently are in-progress so they can see new catalog contents
 * made by the transaction that just committed. This is necessary because those
 * in-progress transactions will use the new catalog's contents from here on
 * (at the very least everything they do needs to be compatible with newer
 * catalog contents).
 */
unsafe fn SnapBuildDistributeSnapshotAndInval(
    builder: *mut SnapBuild,
    lsn: XLogRecPtr,
    xid: TransactionId,
) {
    pg_func!(SnapBuildDistributeSnapshotAndInval);

    /* uninitialized in the C; dlist_foreach sets both fields */
    let mut txn_i: dlist_iter = MaybeUninit::zeroed().assume_init();
    let mut txn: *mut ReorderBufferTXN;

    /*
     * Iterate through all toplevel transactions. This can include
     * subtransactions which we just don't yet know to be that, but that's
     * fine, they will just get an unnecessary snapshot and invalidations
     * queued.
     */
    dlist_foreach!(txn_i, &raw mut (*(*builder).reorder).toplevel_by_lsn, {
        txn = dlist_container!(ReorderBufferTXN, node, txn_i.cur);

        Assert!(TransactionIdIsValid((*txn).xid));

        /*
         * If we don't have a base snapshot yet, there are no changes in this
         * transaction which in turn implies we don't yet need a snapshot at
         * all. We'll add a snapshot when the first change gets queued.
         *
         * Similarly, we don't need to add invalidations to a transaction
         * whose base snapshot is not yet set. Once a base snapshot is built,
         * it will include the xids of committed transactions that have
         * modified the catalog, thus reflecting the new catalog contents. The
         * existing catalog cache will have already been invalidated after
         * processing the invalidations in the transaction that modified
         * catalogs, ensuring that a fresh cache is constructed during
         * decoding.
         *
         * NB: This works correctly even for subtransactions because
         * ReorderBufferAssignChild() takes care to transfer the base snapshot
         * to the top-level transaction, and while iterating the changequeue
         * we'll get the change from the subtxn.
         */
        if !ReorderBufferXidHasBaseSnapshot((*builder).reorder, (*txn).xid) {
            continue;
        }

        /*
         * We don't need to add snapshot or invalidations to prepared
         * transactions as they should not see the new catalog contents.
         */
        if rbtxn_is_prepared(txn) {
            continue;
        }

        elog!(
            DEBUG2,
            "adding a new snapshot and invalidations to %u at %X/%08X",
            (*txn).xid,
            /* LSN_FORMAT_ARGS(lsn) */
            (lsn >> 32) as uint32,
            lsn as uint32
        );

        /*
         * increase the snapshot's refcount for the transaction we are handing
         * it out to
         */
        SnapBuildSnapIncRefcount((*builder).snapshot);
        ReorderBufferAddSnapshot((*builder).reorder, (*txn).xid, lsn, (*builder).snapshot);

        /*
         * Add invalidation messages to the reorder buffer of in-progress
         * transactions except the current committed transaction, for which we
         * will execute invalidations at the end.
         *
         * It is required, otherwise, we will end up using the stale catcache
         * contents built by the current transaction even after its decoding,
         * which should have been invalidated due to concurrent catalog
         * changing transaction.
         *
         * Distribute only the invalidation messages generated by the current
         * committed transaction. Invalidation messages received from other
         * transactions would have already been propagated to the relevant
         * in-progress transactions. This transaction would have processed
         * those invalidations, ensuring that subsequent transactions observe
         * a consistent cache state.
         */
        if (*txn).xid != xid {
            let ninvalidations: uint32;
            let mut msgs: *mut SharedInvalidationMessage = null_mut();

            ninvalidations = ReorderBufferGetInvalidations((*builder).reorder, xid, &raw mut msgs);

            if ninvalidations > 0 {
                Assert!(!msgs.is_null());

                /* (the uint32 is converted to Size) */
                ReorderBufferAddDistributedInvalidations(
                    (*builder).reorder,
                    (*txn).xid,
                    lsn,
                    ninvalidations as Size,
                    msgs,
                );
            }
        }
    });
}

/*
 * Keep track of a new catalog changing transaction that has committed.
 */
unsafe fn SnapBuildAddCommittedTxn(builder: *mut SnapBuild, xid: TransactionId) {
    pg_func!(SnapBuildAddCommittedTxn);

    Assert!(TransactionIdIsValid(xid));

    if (*builder).committed.xcnt == (*builder).committed.xcnt_space {
        /* (size_t arithmetic, as in the C) */
        (*builder).committed.xcnt_space = (*builder)
            .committed
            .xcnt_space
            .wrapping_mul(2)
            .wrapping_add(1);

        elog!(
            DEBUG1,
            "increasing space for committed transactions to %u",
            (*builder).committed.xcnt_space as uint32
        );

        (*builder).committed.xip = repalloc_array::<TransactionId>(
            (*builder).committed.xip,
            (*builder).committed.xcnt_space,
        );
    }

    /*
     * TODO: It might make sense to keep the array sorted here instead of
     * doing it every time we build a new snapshot. On the other hand this
     * gets called repeatedly when a transaction with subtransactions commits.
     */
    /* (xcnt is below xcnt_space here: the array was grown above if not) */
    *(*builder).committed.xip.add((*builder).committed.xcnt) = xid;
    (*builder).committed.xcnt = (*builder).committed.xcnt.wrapping_add(1);
}

/*
 * Remove knowledge about transactions we treat as committed or containing catalog
 * changes that are smaller than ->xmin. Those won't ever get checked via
 * the ->committed or ->catchange array, respectively. The committed xids will
 * get checked via the clog machinery.
 *
 * We can ideally remove the transaction from catchange array once it is
 * finished (committed/aborted) but that could be costly as we need to maintain
 * the xids order in the array.
 */
unsafe fn SnapBuildPurgeOlderTxn(builder: *mut SnapBuild) {
    pg_func!(SnapBuildPurgeOlderTxn);

    let mut off: c_int;
    let workspace: *mut TransactionId;
    let mut surviving_xids: c_int = 0;

    /* not ready yet */
    if !TransactionIdIsNormal((*builder).xmin) {
        return;
    }

    /* TODO: Neater algorithm than just copying and iterating? */
    /* (size_t arithmetic, as in the C) */
    workspace = MemoryContextAlloc(
        (*builder).context,
        (*builder)
            .committed
            .xcnt
            .wrapping_mul(size_of::<TransactionId>()),
    )
    .cast::<TransactionId>();

    /* copy xids that still are interesting to workspace */
    off = 0;
    /* (the int is converted to size_t for the comparison) */
    while (off as usize) < (*builder).committed.xcnt {
        if NormalTransactionIdPrecedes(
            *(*builder).committed.xip.offset(off as isize),
            (*builder).xmin,
        ) {
            /* remove */
        } else {
            /* (surviving_xids <= off) */
            *workspace.offset(surviving_xids as isize) =
                *(*builder).committed.xip.offset(off as isize);
            /* (int counters against a size_t count a restored file sets: they wrap, as in the C) */
            surviving_xids = surviving_xids.wrapping_add(1);
        }
        off = off.wrapping_add(1);
    }

    /* copy workspace back to persistent state */
    /* (the int is converted to size_t) */
    memcpy(
        (*builder).committed.xip.cast::<c_void>(),
        workspace.cast::<c_void>(),
        (surviving_xids as usize).wrapping_mul(size_of::<TransactionId>()),
    );

    elog!(
        DEBUG3,
        "purged committed transactions from %u to %u, xmin: %u, xmax: %u",
        (*builder).committed.xcnt as uint32,
        surviving_xids as uint32,
        (*builder).xmin,
        (*builder).xmax
    );
    /* (the int is converted to size_t) */
    (*builder).committed.xcnt = surviving_xids as usize;

    pfree(workspace.cast::<c_void>());

    /*
     * Purge xids in ->catchange as well. The purged array must also be sorted
     * in xidComparator order.
     */
    if (*builder).catchange.xcnt > 0 {
        /*
         * Since catchange.xip is sorted, we find the lower bound of xids that
         * are still interesting.
         */
        off = 0;
        /* (the int is converted to size_t for the comparison) */
        while (off as usize) < (*builder).catchange.xcnt {
            if TransactionIdFollowsOrEquals(
                *(*builder).catchange.xip.offset(off as isize),
                (*builder).xmin,
            ) {
                break;
            }
            off = off.wrapping_add(1);
        }

        /* (computed in size_t, then converted to int) */
        surviving_xids = (*builder).catchange.xcnt.wrapping_sub(off as usize) as c_int;

        if surviving_xids > 0 {
            /* (the int is converted to size_t) */
            memmove(
                (*builder).catchange.xip.cast::<c_void>(),
                (*builder)
                    .catchange
                    .xip
                    .offset(off as isize)
                    .cast::<c_void>(),
                (surviving_xids as usize).wrapping_mul(size_of::<TransactionId>()),
            );
        } else {
            pfree((*builder).catchange.xip.cast::<c_void>());
            (*builder).catchange.xip = null_mut();
        }

        elog!(
            DEBUG3,
            "purged catalog modifying transactions from %u to %u, xmin: %u, xmax: %u",
            (*builder).catchange.xcnt as uint32,
            surviving_xids as uint32,
            (*builder).xmin,
            (*builder).xmax
        );
        /* (the int is converted to size_t) */
        (*builder).catchange.xcnt = surviving_xids as usize;
    }
}

/*
 * Handle everything that needs to be done when a transaction commits
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SnapBuildCommitTxn(
    builder: *mut SnapBuild,
    lsn: XLogRecPtr,
    xid: TransactionId,
    nsubxacts: c_int,
    subxacts: *mut TransactionId,
    xinfo: uint32,
) {
    pg_func!(SnapBuildCommitTxn);

    let mut nxact: c_int;

    let mut needs_snapshot: bool = false;
    let mut needs_timetravel: bool = false;
    let mut sub_needs_timetravel: bool = false;

    let mut xmax: TransactionId = xid;

    /*
     * Transactions preceding BUILDING_SNAPSHOT will neither be decoded, nor
     * will they be part of a snapshot.  So we don't need to record anything.
     */
    if (*builder).state == SNAPBUILD_START
        || ((*builder).state == SNAPBUILD_BUILDING_SNAPSHOT
            && TransactionIdPrecedes(xid, (*builder).next_phase_at))
    {
        /* ensure that only commits after this are getting replayed */
        if (*builder).start_decoding_at <= lsn {
            (*builder).start_decoding_at = lsn.wrapping_add(1);
        }
        return;
    }

    if (*builder).state < SNAPBUILD_CONSISTENT {
        /* ensure that only commits after this are getting replayed */
        if (*builder).start_decoding_at <= lsn {
            (*builder).start_decoding_at = lsn.wrapping_add(1);
        }

        /*
         * If building an exportable snapshot, force xid to be tracked, even
         * if the transaction didn't modify the catalog.
         */
        if (*builder).building_full_snapshot {
            needs_timetravel = true;
        }
    }

    nxact = 0;
    while nxact < nsubxacts {
        let subxid: TransactionId = *subxacts.offset(nxact as isize);

        /*
         * Add subtransaction to base snapshot if catalog modifying, we don't
         * distinguish to toplevel transactions there.
         */
        if SnapBuildXidHasCatalogChanges(builder, subxid, xinfo) {
            sub_needs_timetravel = true;
            needs_snapshot = true;

            elog!(
                DEBUG1,
                "found subtransaction %u:%u with catalog changes",
                xid,
                subxid
            );

            SnapBuildAddCommittedTxn(builder, subxid);

            if NormalTransactionIdFollows(subxid, xmax) {
                xmax = subxid;
            }
        }
        /*
         * If we're forcing timetravel we also need visibility information
         * about subtransaction, so keep track of subtransaction's state, even
         * if not catalog modifying.  Don't need to distribute a snapshot in
         * that case.
         */
        else if needs_timetravel {
            SnapBuildAddCommittedTxn(builder, subxid);
            if NormalTransactionIdFollows(subxid, xmax) {
                xmax = subxid;
            }
        }
        nxact += 1;
    }

    /* if top-level modified catalog, it'll need a snapshot */
    if SnapBuildXidHasCatalogChanges(builder, xid, xinfo) {
        elog!(
            DEBUG2,
            "found top level transaction %u, with catalog changes",
            xid
        );
        needs_snapshot = true;
        needs_timetravel = true;
        SnapBuildAddCommittedTxn(builder, xid);
    } else if sub_needs_timetravel {
        /* track toplevel txn as well, subxact alone isn't meaningful */
        elog!(
            DEBUG2,
            "forced transaction %u to do timetravel due to one of its subtransactions",
            xid
        );
        needs_timetravel = true;
        SnapBuildAddCommittedTxn(builder, xid);
    } else if needs_timetravel {
        elog!(DEBUG2, "forced transaction %u to do timetravel", xid);

        SnapBuildAddCommittedTxn(builder, xid);
    }

    if !needs_timetravel {
        /* record that we cannot export a general snapshot anymore */
        (*builder).committed.includes_all_transactions = false;
    }

    Assert!(!needs_snapshot || needs_timetravel);

    /*
     * Adjust xmax of the snapshot builder, we only do that for committed,
     * catalog modifying, transactions, everything else isn't interesting for
     * us since we'll never look at the respective rows.
     */
    if needs_timetravel
        && (!TransactionIdIsValid((*builder).xmax)
            || TransactionIdFollowsOrEquals(xmax, (*builder).xmax))
    {
        (*builder).xmax = xmax;
        TransactionIdAdvance(&raw mut (*builder).xmax);
    }

    /* if there's any reason to build a historic snapshot, do so now */
    if needs_snapshot {
        /*
         * If we haven't built a complete snapshot yet there's no need to hand
         * it out, it wouldn't (and couldn't) be used anyway.
         */
        if (*builder).state < SNAPBUILD_FULL_SNAPSHOT {
            return;
        }

        /*
         * Decrease the snapshot builder's refcount of the old snapshot, note
         * that it still will be used if it has been handed out to the
         * reorderbuffer earlier.
         */
        if !(*builder).snapshot.is_null() {
            SnapBuildSnapDecRefcount((*builder).snapshot);
        }

        (*builder).snapshot = SnapBuildBuildSnapshot(builder);

        /* we might need to execute invalidations, add snapshot */
        if !ReorderBufferXidHasBaseSnapshot((*builder).reorder, xid) {
            SnapBuildSnapIncRefcount((*builder).snapshot);
            ReorderBufferSetBaseSnapshot((*builder).reorder, xid, lsn, (*builder).snapshot);
        }

        /* refcount of the snapshot builder for the new snapshot */
        SnapBuildSnapIncRefcount((*builder).snapshot);

        /*
         * Add a new catalog snapshot and invalidations messages to all
         * currently running transactions.
         */
        SnapBuildDistributeSnapshotAndInval(builder, lsn, xid);
    }
}

/*
 * Check the reorder buffer and the snapshot to see if the given transaction has
 * modified catalogs.
 */
#[inline(always)]
unsafe fn SnapBuildXidHasCatalogChanges(
    builder: *mut SnapBuild,
    xid: TransactionId,
    xinfo: uint32,
) -> bool {
    if ReorderBufferXidHasCatalogChanges((*builder).reorder, xid) {
        return true;
    }

    /*
     * The transactions that have changed catalogs must have invalidation
     * info.
     */
    if (xinfo & XACT_XINFO_HAS_INVALS) == 0 {
        return false;
    }

    /* Check the catchange XID array */
    (*builder).catchange.xcnt > 0
        && !bsearch(
            (&raw const xid).cast::<c_void>(),
            (*builder).catchange.xip.cast::<c_void>(),
            (*builder).catchange.xcnt,
            size_of::<TransactionId>(),
            Some(xidComparator),
        )
        .is_null()
}

/* -----------------------------------
 * Snapshot building functions dealing with xlog records
 * -----------------------------------
 */

/*
 * Process a running xacts record, and use its information to first build a
 * historic snapshot and later to release resources that aren't needed
 * anymore.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SnapBuildProcessRunningXacts(
    builder: *mut SnapBuild,
    lsn: XLogRecPtr,
    running: *mut xl_running_xacts,
) {
    pg_func!(SnapBuildProcessRunningXacts);

    let txn: *mut ReorderBufferTXN;
    let mut xmin: TransactionId;

    /*
     * If we're not consistent yet, inspect the record to see whether it
     * allows to get closer to being consistent. If we are consistent, dump
     * our snapshot so others or we, after a restart, can use it.
     */
    if (*builder).state < SNAPBUILD_CONSISTENT {
        /* returns false if there's no point in performing cleanup just yet */
        if !SnapBuildFindSnapshot(builder, lsn, running) {
            return;
        }
    } else {
        SnapBuildSerialize(builder, lsn);
    }

    /*
     * Update range of interesting xids based on the running xacts
     * information. We don't increase ->xmax using it, because once we are in
     * a consistent state we can do that ourselves and much more efficiently
     * so, because we only need to do it for catalog transactions since we
     * only ever look at those.
     *
     * NB: We only increase xmax when a catalog modifying transaction commits
     * (see SnapBuildCommitTxn).  Because of this, xmax can be lower than
     * xmin, which looks odd but is correct and actually more efficient, since
     * we hit fast paths in heapam_visibility.c.
     */
    (*builder).xmin = (*running).oldestRunningXid;

    /* Remove transactions we don't need to keep track off anymore */
    SnapBuildPurgeOlderTxn(builder);

    /*
     * Advance the xmin limit for the current replication slot, to allow
     * vacuum to clean up the tuples this slot has been protecting.
     *
     * The reorderbuffer might have an xmin among the currently running
     * snapshots; use it if so.  If not, we need only consider the snapshots
     * we'll produce later, which can't be less than the oldest running xid in
     * the record we're reading now.
     */
    xmin = ReorderBufferGetOldestXmin((*builder).reorder);
    if xmin == InvalidTransactionId {
        xmin = (*running).oldestRunningXid;
    }
    elog!(
        DEBUG3,
        "xmin: %u, xmax: %u, oldest running: %u, oldest xmin: %u",
        (*builder).xmin,
        (*builder).xmax,
        (*running).oldestRunningXid,
        xmin
    );
    LogicalIncreaseXminForSlot(lsn, xmin);

    /*
     * Also tell the slot where we can restart decoding from. We don't want to
     * do that after every commit because changing that implies an fsync of
     * the logical slot's state file, so we only do it every time we see a
     * running xacts record.
     *
     * Do so by looking for the oldest in progress transaction (determined by
     * the first LSN of any of its relevant records). Every transaction
     * remembers the last location we stored the snapshot to disk before its
     * beginning. That point is where we can restart from.
     */

    /*
     * Can't know about a serialized snapshot's location if we're not
     * consistent.
     */
    if (*builder).state < SNAPBUILD_CONSISTENT {
        return;
    }

    txn = ReorderBufferGetOldestTXN((*builder).reorder);

    /*
     * oldest ongoing txn might have started when we didn't yet serialize
     * anything because we hadn't reached a consistent state yet.
     */
    if !txn.is_null() && XLogRecPtrIsValid((*txn).restart_decoding_lsn) {
        LogicalIncreaseRestartDecodingForSlot(lsn, (*txn).restart_decoding_lsn);
    }
    /*
     * No in-progress transaction, can reuse the last serialized snapshot if
     * we have one.
     */
    else if txn.is_null()
        && XLogRecPtrIsValid((*(*builder).reorder).current_restart_decoding_lsn)
        && XLogRecPtrIsValid((*builder).last_serialized_snapshot)
    {
        LogicalIncreaseRestartDecodingForSlot(lsn, (*builder).last_serialized_snapshot);
    }
}

/*
 * Build the start of a snapshot that's capable of decoding the catalog.
 *
 * Helper function for SnapBuildProcessRunningXacts() while we're not yet
 * consistent.
 *
 * Returns true if there is a point in performing internal maintenance/cleanup
 * using the xl_running_xacts record.
 */
unsafe fn SnapBuildFindSnapshot(
    builder: *mut SnapBuild,
    lsn: XLogRecPtr,
    running: *mut xl_running_xacts,
) -> bool {
    pg_func!(SnapBuildFindSnapshot);

    /* ---
     * Build catalog decoding snapshot incrementally using information about
     * the currently running transactions. There are several ways to do that:
     *
     * a) There were no running transactions when the xl_running_xacts record
     *	  was inserted, jump to CONSISTENT immediately. We might find such a
     *	  state while waiting on c)'s sub-states.
     *
     * b) This (in a previous run) or another decoding slot serialized a
     *	  snapshot to disk that we can use. Can't use this method while finding
     *	  the start point for decoding changes as the restart LSN would be an
     *	  arbitrary LSN but we need to find the start point to extract changes
     *	  where we won't see the data for partial transactions. Also, we cannot
     *	  use this method when a slot needs a full snapshot for export or direct
     *	  use, as that snapshot will only contain catalog modifying transactions.
     *
     * c) First incrementally build a snapshot for catalog tuples
     *	  (BUILDING_SNAPSHOT), that requires all, already in-progress,
     *	  transactions to finish.  Every transaction starting after that
     *	  (FULL_SNAPSHOT state), has enough information to be decoded.  But
     *	  for older running transactions no viable snapshot exists yet, so
     *	  CONSISTENT will only be reached once all of those have finished.
     * ---
     */

    /*
     * xl_running_xacts record is older than what we can use, we might not
     * have all necessary catalog rows anymore.
     */
    if TransactionIdIsNormal((*builder).initial_xmin_horizon)
        && NormalTransactionIdPrecedes((*running).oldestRunningXid, (*builder).initial_xmin_horizon)
    {
        ereport!(
            DEBUG1,
            errmsg_internal!(
                "skipping snapshot at %X/%08X while building logical decoding snapshot, xmin horizon too low",
                /* LSN_FORMAT_ARGS(lsn) */
                (lsn >> 32) as uint32,
                lsn as uint32
            ),
            errdetail_internal!(
                "initial xmin horizon of %u vs the snapshot's %u",
                (*builder).initial_xmin_horizon,
                (*running).oldestRunningXid
            )
        );

        SnapBuildWaitSnapshot(running, (*builder).initial_xmin_horizon);

        return true;
    }

    /*
     * a) No transaction were running, we can jump to consistent.
     *
     * This is not affected by races around xl_running_xacts, because we can
     * miss transaction commits, but currently not transactions starting.
     *
     * NB: We might have already started to incrementally assemble a snapshot,
     * so we need to be careful to deal with that.
     */
    if (*running).oldestRunningXid == (*running).nextXid {
        if !XLogRecPtrIsValid((*builder).start_decoding_at) || (*builder).start_decoding_at <= lsn {
            /* can decode everything after this */
            (*builder).start_decoding_at = lsn.wrapping_add(1);
        }

        /* As no transactions were running xmin/xmax can be trivially set. */
        (*builder).xmin = (*running).nextXid; /* < are finished */
        (*builder).xmax = (*running).nextXid; /* >= are running */

        /* so we can safely use the faster comparisons */
        Assert!(TransactionIdIsNormal((*builder).xmin));
        Assert!(TransactionIdIsNormal((*builder).xmax));

        (*builder).state = SNAPBUILD_CONSISTENT;
        (*builder).next_phase_at = InvalidTransactionId;

        ereport!(
            LogicalDecodingLogLevel(),
            errmsg!(
                "logical decoding found consistent point at %X/%08X",
                /* LSN_FORMAT_ARGS(lsn) */
                (lsn >> 32) as uint32,
                lsn as uint32
            ),
            errdetail!("There are no running transactions.")
        );

        return false;
    }
    /*
     * b) valid on disk state and while neither building full snapshot nor
     * creating a slot.
     */
    else if !(*builder).building_full_snapshot
        && !(*builder).in_slot_creation
        && SnapBuildRestore(builder, lsn)
    {
        /* there won't be any state to cleanup */
        return false;
    }
    /*
     * c) transition from START to BUILDING_SNAPSHOT.
     *
     * In START state, and a xl_running_xacts record with running xacts is
     * encountered.  In that case, switch to BUILDING_SNAPSHOT state, and
     * record xl_running_xacts->nextXid.  Once all running xacts have finished
     * (i.e. they're all >= nextXid), we have a complete catalog snapshot.  It
     * might look that we could use xl_running_xacts's ->xids information to
     * get there quicker, but that is problematic because transactions marked
     * as running, might already have inserted their commit record - it's
     * infeasible to change that with locking.
     */
    else if (*builder).state == SNAPBUILD_START {
        (*builder).state = SNAPBUILD_BUILDING_SNAPSHOT;
        (*builder).next_phase_at = (*running).nextXid;

        /*
         * Start with an xmin/xmax that's correct for future, when all the
         * currently running transactions have finished. We'll update both
         * while waiting for the pending transactions to finish.
         */
        (*builder).xmin = (*running).nextXid; /* < are finished */
        (*builder).xmax = (*running).nextXid; /* >= are running */

        /* so we can safely use the faster comparisons */
        Assert!(TransactionIdIsNormal((*builder).xmin));
        Assert!(TransactionIdIsNormal((*builder).xmax));

        ereport!(
            LOG,
            errmsg!(
                "logical decoding found initial starting point at %X/%08X",
                /* LSN_FORMAT_ARGS(lsn) */
                (lsn >> 32) as uint32,
                lsn as uint32
            ),
            errdetail!(
                "Waiting for transactions (approximately %d) older than %u to end.",
                (*running).xcnt,
                (*running).nextXid
            )
        );

        SnapBuildWaitSnapshot(running, (*running).nextXid);
    }
    /*
     * c) transition from BUILDING_SNAPSHOT to FULL_SNAPSHOT.
     *
     * In BUILDING_SNAPSHOT state, and this xl_running_xacts' oldestRunningXid
     * is >= than nextXid from when we switched to BUILDING_SNAPSHOT.  This
     * means all transactions starting afterwards have enough information to
     * be decoded.  Switch to FULL_SNAPSHOT.
     */
    else if (*builder).state == SNAPBUILD_BUILDING_SNAPSHOT
        && TransactionIdPrecedesOrEquals((*builder).next_phase_at, (*running).oldestRunningXid)
    {
        (*builder).state = SNAPBUILD_FULL_SNAPSHOT;
        (*builder).next_phase_at = (*running).nextXid;

        ereport!(
            LOG,
            errmsg!(
                "logical decoding found initial consistent point at %X/%08X",
                /* LSN_FORMAT_ARGS(lsn) */
                (lsn >> 32) as uint32,
                lsn as uint32
            ),
            errdetail!(
                "Waiting for transactions (approximately %d) older than %u to end.",
                (*running).xcnt,
                (*running).nextXid
            )
        );

        SnapBuildWaitSnapshot(running, (*running).nextXid);
    }
    /*
     * c) transition from FULL_SNAPSHOT to CONSISTENT.
     *
     * In FULL_SNAPSHOT state, and this xl_running_xacts' oldestRunningXid is
     * >= than nextXid from when we switched to FULL_SNAPSHOT.  This means all
     * transactions that are currently in progress have a catalog snapshot,
     * and all their changes have been collected.  Switch to CONSISTENT.
     */
    else if (*builder).state == SNAPBUILD_FULL_SNAPSHOT
        && TransactionIdPrecedesOrEquals((*builder).next_phase_at, (*running).oldestRunningXid)
    {
        (*builder).state = SNAPBUILD_CONSISTENT;
        (*builder).next_phase_at = InvalidTransactionId;

        ereport!(
            LogicalDecodingLogLevel(),
            errmsg!(
                "logical decoding found consistent point at %X/%08X",
                /* LSN_FORMAT_ARGS(lsn) */
                (lsn >> 32) as uint32,
                lsn as uint32
            ),
            errdetail!("There are no old transactions anymore.")
        );
    }

    /*
     * We already started to track running xacts and need to wait for all
     * in-progress ones to finish. We fall through to the normal processing of
     * records so incremental cleanup can be performed.
     */
    true
}

/* ---
 * Iterate through xids in record, wait for all older than the cutoff to
 * finish.  Then, if possible, log a new xl_running_xacts record.
 *
 * This isn't required for the correctness of decoding, but to:
 * a) allow isolationtester to notice that we're currently waiting for
 *	  something.
 * b) log a new xl_running_xacts record where it'd be helpful, without having
 *	  to wait for bgwriter or checkpointer.
 * ---
 */
unsafe fn SnapBuildWaitSnapshot(running: *mut xl_running_xacts, cutoff: TransactionId) {
    pg_func!(SnapBuildWaitSnapshot);

    let mut off: c_int;

    off = 0;
    while off < (*running).xcnt {
        let xid: TransactionId = *(&raw mut (*running).xids)
            .cast::<TransactionId>()
            .offset(off as isize);

        /*
         * Upper layers should prevent that we ever need to wait on ourselves.
         * Check anyway, since failing to do so would either result in an
         * endless wait or an Assert() failure.
         */
        if TransactionIdIsCurrentTransactionId(xid) {
            elog!(ERROR, "waiting for ourselves");
        }

        if TransactionIdFollows(xid, cutoff) {
            off += 1;
            continue;
        }

        XactLockTableWait(xid, null_mut(), null_mut(), XLTW_None);
        off += 1;
    }

    /*
     * All transactions we needed to finish finished - try to ensure there is
     * another xl_running_xacts record in a timely manner, without having to
     * wait for bgwriter or checkpointer to log one.  During recovery we can't
     * enforce that, so we'll have to wait.
     */
    if !RecoveryInProgress() {
        LogStandbySnapshot();
    }
}

/*
 * #define SnapBuildOnDiskConstantSize \
 *	offsetof(SnapBuildOnDisk, builder)
 */
const SnapBuildOnDiskConstantSize: usize = offset_of!(SnapBuildOnDisk, builder);
/*
 * #define SnapBuildOnDiskNotChecksummedSize \
 *	offsetof(SnapBuildOnDisk, version)
 */
const SnapBuildOnDiskNotChecksummedSize: usize = offset_of!(SnapBuildOnDisk, version);

/*
 * The on-disk format is SnapBuildOnDisk followed by the committed and the
 * catalog-changes XID arrays.  Its layout, from a C program built against
 * the headers (the bindings assert the same numbers):
 * magic 0, checksum 4, version 8, length 12, builder 16 (SnapBuild, 128
 * bytes: state 0, padding 4-7, context 8, xmin 16, xmax 20,
 * start_decoding_at 24, two_phase_at 32, initial_xmin_horizon 40,
 * building_full_snapshot 44, in_slot_creation 45, padding 46-47, snapshot
 * 48, last_serialized_snapshot 56, reorder 64, next_phase_at 72, padding
 * 76-79, committed.xcnt 80, committed.xcnt_space 88,
 * committed.includes_all_transactions 96, padding 97-103, committed.xip 104,
 * catchange.xcnt 112, catchange.xip 120); 144 bytes in all.
 */
const _: () = {
    assert!(size_of::<SnapBuildOnDisk>() == 144);
    assert!(offset_of!(SnapBuildOnDisk, magic) == 0);
    assert!(offset_of!(SnapBuildOnDisk, checksum) == 4);
    assert!(offset_of!(SnapBuildOnDisk, version) == 8);
    assert!(offset_of!(SnapBuildOnDisk, length) == 12);
    assert!(offset_of!(SnapBuildOnDisk, builder) == 16);
    assert!(size_of::<SnapBuild>() == 128);
    assert!(SnapBuildOnDiskConstantSize == 16);
    assert!(SnapBuildOnDiskNotChecksummedSize == 8);
};

/* #define SNAPBUILD_MAGIC 0x51A1E001 (an int constant) */
const SNAPBUILD_MAGIC: c_int = 0x51A1E001;
/* #define SNAPBUILD_VERSION 6 */
const SNAPBUILD_VERSION: c_int = 6;

/*
 * Store/Load a snapshot from disk, depending on the snapshot builder's state.
 *
 * Supposed to be used by external (i.e. not snapbuild.c) code that just read
 * a record that's a potential location for a serialized snapshot.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SnapBuildSerializationPoint(builder: *mut SnapBuild, lsn: XLogRecPtr) {
    if (*builder).state < SNAPBUILD_CONSISTENT {
        SnapBuildRestore(builder, lsn);
    } else {
        SnapBuildSerialize(builder, lsn);
    }
}

/*
 * Serialize the snapshot 'builder' at the location 'lsn' if it hasn't already
 * been done by another decoding process.
 */
/* the C's last `ondisk_c += sz` is not read again: kept */
#[allow(unused_assignments)]
unsafe fn SnapBuildSerialize(builder: *mut SnapBuild, lsn: XLogRecPtr) {
    pg_func!(SnapBuildSerialize);

    let needed_length: Size;
    let mut ondisk: *mut SnapBuildOnDisk = null_mut();
    let mut catchange_xip: *mut TransactionId = null_mut();
    let old_ctx: MemoryContext;
    let catchange_xcnt: usize;
    let mut ondisk_c: *mut c_char;
    let fd: c_int;
    /* uninitialized in the C; sprintf() fills it */
    let mut tmppath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    /* uninitialized in the C; sprintf() fills it */
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let ret: c_int;
    let mut stat_buf: MaybeUninit<stat> = MaybeUninit::uninit();
    let mut sz: Size;

    Assert!(XLogRecPtrIsValid(lsn));
    Assert!(
        !XLogRecPtrIsValid((*builder).last_serialized_snapshot)
            || (*builder).last_serialized_snapshot <= lsn
    );

    /*
     * no point in serializing if we cannot continue to work immediately after
     * restoring the snapshot
     */
    if (*builder).state < SNAPBUILD_CONSISTENT {
        return;
    }

    /* consistent snapshots have no next phase */
    Assert!((*builder).next_phase_at == InvalidTransactionId);

    'out: {
        /*
         * We identify snapshots by the LSN they are valid for. We don't need to
         * include timelines in the name as each LSN maps to exactly one timeline
         * unless the user used pg_resetwal or similar. If a user did so, there's
         * no hope continuing to decode anyway.
         */
        sprintf!(
            path.as_mut_ptr(),
            "%s/%X-%X.snap",
            PG_LOGICAL_SNAPSHOTS_DIR.as_ptr(),
            /* LSN_FORMAT_ARGS(lsn) */
            (lsn >> 32) as uint32,
            lsn as uint32
        );

        /*
         * first check whether some other backend already has written the snapshot
         * for this LSN. It's perfectly fine if there's none, so we accept ENOENT
         * as a valid state. Everything else is an unexpected error.
         */
        ret = stat(path.as_ptr(), stat_buf.as_mut_ptr());

        if ret != 0 && *errno() != ENOENT {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not stat file \"%s\": %m", path.as_ptr())
            );
        } else if ret == 0 {
            /*
             * somebody else has already serialized to this point, don't overwrite
             * but remember location, so we don't need to read old data again.
             *
             * To be sure it has been synced to disk after the rename() from the
             * tempfile filename to the real filename, we just repeat the fsync.
             * That ought to be cheap because in most scenarios it should already
             * be safely on disk.
             */
            fsync_fname(path.as_ptr(), false);
            fsync_fname(PG_LOGICAL_SNAPSHOTS_DIR.as_ptr(), true);

            (*builder).last_serialized_snapshot = lsn;
            break 'out;
        }

        /*
         * there is an obvious race condition here between the time we stat(2) the
         * file and us writing the file. But we rename the file into place
         * atomically and all files created need to contain the same data anyway,
         * so this is perfectly fine, although a bit of a resource waste. Locking
         * seems like pointless complication.
         */
        elog!(DEBUG1, "serializing snapshot to %s", path.as_ptr());

        /* to make sure only we will write to this tempfile, include pid */
        sprintf!(
            tmppath.as_mut_ptr(),
            "%s/%X-%X.snap.%d.tmp",
            PG_LOGICAL_SNAPSHOTS_DIR.as_ptr(),
            /* LSN_FORMAT_ARGS(lsn) */
            (lsn >> 32) as uint32,
            lsn as uint32,
            MyProcPid
        );

        /*
         * Unlink temporary file if it already exists, needs to have been before a
         * crash/error since we won't enter this function twice from within a
         * single decoding slot/backend and the temporary file contains the pid of
         * the current process.
         */
        if unlink(tmppath.as_ptr()) != 0 && *errno() != ENOENT {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not remove file \"%s\": %m", tmppath.as_ptr())
            );
        }

        old_ctx = MemoryContextSwitchTo((*builder).context);

        /* Get the catalog modifying transactions that are yet not committed */
        catchange_xip = ReorderBufferGetCatalogChangesXacts((*builder).reorder);
        /* (the uint32 is converted to size_t) */
        catchange_xcnt = dclist_count(&raw const (*(*builder).reorder).catchange_txns) as usize;

        /* (size_t arithmetic, as in the C) */
        needed_length = size_of::<SnapBuildOnDisk>().wrapping_add(
            size_of::<TransactionId>()
                .wrapping_mul((*builder).committed.xcnt.wrapping_add(catchange_xcnt)),
        );

        ondisk_c = palloc0(needed_length).cast::<c_char>();
        ondisk = ondisk_c.cast::<SnapBuildOnDisk>();
        /* (the int constants are converted to uint32) */
        (*ondisk).magic = SNAPBUILD_MAGIC as uint32;
        (*ondisk).version = SNAPBUILD_VERSION as uint32;
        /* (the Size is converted to uint32) */
        (*ondisk).length = needed_length as uint32;
        INIT_CRC32C(&raw mut (*ondisk).checksum);
        COMP_CRC32C(
            &raw mut (*ondisk).checksum,
            ondisk
                .cast::<c_char>()
                .add(SnapBuildOnDiskNotChecksummedSize),
            SnapBuildOnDiskConstantSize - SnapBuildOnDiskNotChecksummedSize,
        );
        ondisk_c = ondisk_c.add(size_of::<SnapBuildOnDisk>());

        memcpy(
            (&raw mut (*ondisk).builder).cast::<c_void>(),
            builder.cast::<c_void>(),
            size_of::<SnapBuild>(),
        );
        /* NULL-ify memory-only data */
        (*ondisk).builder.context = null_mut();
        (*ondisk).builder.snapshot = null_mut();
        (*ondisk).builder.reorder = null_mut();
        (*ondisk).builder.committed.xip = null_mut();
        (*ondisk).builder.catchange.xip = null_mut();
        /* update catchange only on disk data */
        (*ondisk).builder.catchange.xcnt = catchange_xcnt;

        COMP_CRC32C(
            &raw mut (*ondisk).checksum,
            &raw const (*ondisk).builder,
            size_of::<SnapBuild>(),
        );

        /* copy committed xacts */
        if (*builder).committed.xcnt > 0 {
            sz = size_of::<TransactionId>().wrapping_mul((*builder).committed.xcnt);
            memcpy(
                ondisk_c.cast::<c_void>(),
                (*builder).committed.xip.cast::<c_void>(),
                sz,
            );
            COMP_CRC32C(&raw mut (*ondisk).checksum, ondisk_c, sz);
            ondisk_c = ondisk_c.add(sz);
        }

        /* copy catalog modifying xacts */
        if catchange_xcnt > 0 {
            sz = size_of::<TransactionId>().wrapping_mul(catchange_xcnt);
            memcpy(
                ondisk_c.cast::<c_void>(),
                catchange_xip.cast::<c_void>(),
                sz,
            );
            COMP_CRC32C(&raw mut (*ondisk).checksum, ondisk_c, sz);
            ondisk_c = ondisk_c.add(sz);
        }

        FIN_CRC32C(&raw mut (*ondisk).checksum);

        /* we have valid data now, open tempfile and write it there */
        fd = OpenTransientFile(tmppath.as_ptr(), O_CREAT | O_EXCL | O_WRONLY | PG_BINARY);
        if fd < 0 {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not open file \"%s\": %m", tmppath.as_ptr())
            );
        }

        *errno() = 0;
        pgstat_report_wait_start(WAIT_EVENT_SNAPBUILD_WRITE);
        /* (the ssize_t result is converted to size_t for the comparison) */
        if (write(fd, ondisk.cast::<c_void>(), needed_length)) as Size != needed_length {
            let save_errno: c_int = *errno();

            CloseTransientFile(fd);

            /* if write didn't set errno, assume problem is no disk space */
            *errno() = if save_errno != 0 { save_errno } else { ENOSPC };
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not write to file \"%s\": %m", tmppath.as_ptr())
            );
        }
        pgstat_report_wait_end();

        /*
         * fsync the file before renaming so that even if we crash after this we
         * have either a fully valid file or nothing.
         *
         * It's safe to just ERROR on fsync() here because we'll retry the whole
         * operation including the writes.
         *
         * TODO: Do the fsync() via checkpoints/restartpoints, doing it here has
         * some noticeable overhead since it's performed synchronously during
         * decoding?
         */
        pgstat_report_wait_start(WAIT_EVENT_SNAPBUILD_SYNC);
        if pg_fsync(fd) != 0 {
            let save_errno: c_int = *errno();

            CloseTransientFile(fd);
            *errno() = save_errno;
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not fsync file \"%s\": %m", tmppath.as_ptr())
            );
        }
        pgstat_report_wait_end();

        if CloseTransientFile(fd) != 0 {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not close file \"%s\": %m", tmppath.as_ptr())
            );
        }

        fsync_fname(PG_LOGICAL_SNAPSHOTS_DIR.as_ptr(), true);

        /*
         * We may overwrite the work from some other backend, but that's ok, our
         * snapshot is valid as well, we'll just have done some superfluous work.
         */
        if rename(tmppath.as_ptr(), path.as_ptr()) != 0 {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!(
                    "could not rename file \"%s\" to \"%s\": %m",
                    tmppath.as_ptr(),
                    path.as_ptr()
                )
            );
        }

        /* make sure we persist */
        fsync_fname(path.as_ptr(), false);
        fsync_fname(PG_LOGICAL_SNAPSHOTS_DIR.as_ptr(), true);

        /*
         * Now there's no way we can lose the dumped state anymore, remember this
         * as a serialization point.
         */
        (*builder).last_serialized_snapshot = lsn;

        MemoryContextSwitchTo(old_ctx);
    }

    /* out: */
    ReorderBufferSetRestartPoint((*builder).reorder, (*builder).last_serialized_snapshot);
    /* be tidy */
    if !ondisk.is_null() {
        pfree(ondisk.cast::<c_void>());
    }
    if !catchange_xip.is_null() {
        pfree(catchange_xip.cast::<c_void>());
    }
}

/*
 * Restore the logical snapshot file contents to 'ondisk'.
 *
 * 'context' is the memory context where the catalog modifying/committed xid
 * will live.
 * If 'missing_ok' is true, will not throw an error if the file is not found.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SnapBuildRestoreSnapshot(
    ondisk: *mut SnapBuildOnDisk,
    lsn: XLogRecPtr,
    context: MemoryContext,
    missing_ok: bool,
) -> bool {
    pg_func!(SnapBuildRestoreSnapshot);

    let fd: c_int;
    let mut checksum: pg_crc32c = 0;
    let mut sz: Size;
    /* uninitialized in the C; sprintf() fills it */
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

    sprintf!(
        path.as_mut_ptr(),
        "%s/%X-%X.snap",
        PG_LOGICAL_SNAPSHOTS_DIR.as_ptr(),
        /* LSN_FORMAT_ARGS(lsn) */
        (lsn >> 32) as uint32,
        lsn as uint32
    );

    fd = OpenTransientFile(path.as_ptr(), O_RDONLY | PG_BINARY);

    if fd < 0 {
        if missing_ok && *errno() == ENOENT {
            return false;
        }

        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not open file \"%s\": %m", path.as_ptr())
        );
    }

    /* ----
     * Make sure the snapshot had been stored safely to disk, that's normally
     * cheap.
     * Note that we do not need PANIC here, nobody will be able to use the
     * slot without fsyncing, and saving it won't succeed without an fsync()
     * either...
     * ----
     */
    fsync_fname(path.as_ptr(), false);
    fsync_fname(PG_LOGICAL_SNAPSHOTS_DIR.as_ptr(), true);

    /* read statically sized portion of snapshot */
    SnapBuildRestoreContents(
        fd,
        ondisk.cast::<c_void>(),
        SnapBuildOnDiskConstantSize,
        path.as_ptr(),
    );

    /* (the int constant is converted to uint32 for the comparison) */
    if (*ondisk).magic != SNAPBUILD_MAGIC as uint32 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "snapbuild state file \"%s\" has wrong magic number: %u instead of %u",
                path.as_ptr(),
                (*ondisk).magic,
                SNAPBUILD_MAGIC as c_uint
            )
        );
    }

    /* (the int constant is converted to uint32 for the comparison) */
    if (*ondisk).version != SNAPBUILD_VERSION as uint32 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "snapbuild state file \"%s\" has unsupported version: %u instead of %u",
                path.as_ptr(),
                (*ondisk).version,
                SNAPBUILD_VERSION as c_uint
            )
        );
    }

    INIT_CRC32C(&raw mut checksum);
    COMP_CRC32C(
        &raw mut checksum,
        ondisk
            .cast::<c_char>()
            .add(SnapBuildOnDiskNotChecksummedSize),
        SnapBuildOnDiskConstantSize - SnapBuildOnDiskNotChecksummedSize,
    );

    /* read SnapBuild */
    SnapBuildRestoreContents(
        fd,
        (&raw mut (*ondisk).builder).cast::<c_void>(),
        size_of::<SnapBuild>(),
        path.as_ptr(),
    );
    COMP_CRC32C(
        &raw mut checksum,
        &raw const (*ondisk).builder,
        size_of::<SnapBuild>(),
    );

    /* restore committed xacts information */
    if (*ondisk).builder.committed.xcnt > 0 {
        /* (a count read from the file: usize arithmetic, as in the C) */
        sz = size_of::<TransactionId>().wrapping_mul((*ondisk).builder.committed.xcnt);
        (*ondisk).builder.committed.xip =
            MemoryContextAllocZero(context, sz).cast::<TransactionId>();
        SnapBuildRestoreContents(
            fd,
            (*ondisk).builder.committed.xip.cast::<c_void>(),
            sz,
            path.as_ptr(),
        );
        COMP_CRC32C(&raw mut checksum, (*ondisk).builder.committed.xip, sz);
    }

    /* restore catalog modifying xacts information */
    if (*ondisk).builder.catchange.xcnt > 0 {
        /* (a count read from the file: usize arithmetic, as in the C) */
        sz = size_of::<TransactionId>().wrapping_mul((*ondisk).builder.catchange.xcnt);
        (*ondisk).builder.catchange.xip =
            MemoryContextAllocZero(context, sz).cast::<TransactionId>();
        SnapBuildRestoreContents(
            fd,
            (*ondisk).builder.catchange.xip.cast::<c_void>(),
            sz,
            path.as_ptr(),
        );
        COMP_CRC32C(&raw mut checksum, (*ondisk).builder.catchange.xip, sz);
    }

    if CloseTransientFile(fd) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not close file \"%s\": %m", path.as_ptr())
        );
    }

    FIN_CRC32C(&raw mut checksum);

    /* verify checksum of what we've read */
    if !EQ_CRC32C(checksum, (*ondisk).checksum) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!(
                "checksum mismatch for snapbuild state file \"%s\": is %u, should be %u",
                path.as_ptr(),
                checksum,
                (*ondisk).checksum
            )
        );
    }

    true
}

/*
 * Restore a snapshot into 'builder' if previously one has been stored at the
 * location indicated by 'lsn'. Returns true if successful, false otherwise.
 */
/* the C's last stores to ondisk's pointers are not read again: kept */
#[allow(unused_assignments)]
unsafe fn SnapBuildRestore(builder: *mut SnapBuild, lsn: XLogRecPtr) -> bool {
    pg_func!(SnapBuildRestore);

    /* uninitialized in the C; SnapBuildRestoreSnapshot() fills it */
    let mut ondisk: SnapBuildOnDisk = zeroed();

    /* no point in loading a snapshot if we're already there */
    if (*builder).state == SNAPBUILD_CONSISTENT {
        return false;
    }

    /* validate and restore the snapshot to 'ondisk' */
    if !SnapBuildRestoreSnapshot(&raw mut ondisk, lsn, (*builder).context, true) {
        return false;
    }

    'snapshot_not_interesting: {
        /*
         * ok, we now have a sensible snapshot here, figure out if it has more
         * information than we have.
         */

        /*
         * We are only interested in consistent snapshots for now, comparing
         * whether one incomplete snapshot is more "advanced" seems to be
         * unnecessarily complex.
         */
        if ondisk.builder.state < SNAPBUILD_CONSISTENT {
            break 'snapshot_not_interesting;
        }

        /*
         * Don't use a snapshot that requires an xmin that we cannot guarantee to
         * be available.
         */
        if TransactionIdPrecedes(ondisk.builder.xmin, (*builder).initial_xmin_horizon) {
            break 'snapshot_not_interesting;
        }

        /*
         * Consistent snapshots have no next phase. Reset next_phase_at as it is
         * possible that an old value may remain.
         */
        Assert!(ondisk.builder.next_phase_at == InvalidTransactionId);
        (*builder).next_phase_at = InvalidTransactionId;

        /* ok, we think the snapshot is sensible, copy over everything important */
        (*builder).xmin = ondisk.builder.xmin;
        (*builder).xmax = ondisk.builder.xmax;
        (*builder).state = ondisk.builder.state;

        (*builder).committed.xcnt = ondisk.builder.committed.xcnt;
        /* We only allocated/stored xcnt, not xcnt_space xids ! */
        /* don't overwrite preallocated xip, if we don't have anything here */
        if (*builder).committed.xcnt > 0 {
            pfree((*builder).committed.xip.cast::<c_void>());
            (*builder).committed.xcnt_space = ondisk.builder.committed.xcnt;
            (*builder).committed.xip = ondisk.builder.committed.xip;
        }
        ondisk.builder.committed.xip = null_mut();

        /* set catalog modifying transactions */
        if !(*builder).catchange.xip.is_null() {
            pfree((*builder).catchange.xip.cast::<c_void>());
        }
        (*builder).catchange.xcnt = ondisk.builder.catchange.xcnt;
        (*builder).catchange.xip = ondisk.builder.catchange.xip;
        ondisk.builder.catchange.xip = null_mut();

        /* our snapshot is not interesting anymore, build a new one */
        if !(*builder).snapshot.is_null() {
            SnapBuildSnapDecRefcount((*builder).snapshot);
        }
        (*builder).snapshot = SnapBuildBuildSnapshot(builder);
        SnapBuildSnapIncRefcount((*builder).snapshot);

        ReorderBufferSetRestartPoint((*builder).reorder, lsn);

        Assert!((*builder).state == SNAPBUILD_CONSISTENT);

        ereport!(
            LogicalDecodingLogLevel(),
            errmsg!(
                "logical decoding found consistent point at %X/%08X",
                /* LSN_FORMAT_ARGS(lsn) */
                (lsn >> 32) as uint32,
                lsn as uint32
            ),
            errdetail!("Logical decoding will begin using saved snapshot.")
        );
        return true;
    }

    /* snapshot_not_interesting: */
    if !ondisk.builder.committed.xip.is_null() {
        pfree(ondisk.builder.committed.xip.cast::<c_void>());
    }
    if !ondisk.builder.catchange.xip.is_null() {
        pfree(ondisk.builder.catchange.xip.cast::<c_void>());
    }
    false
}

/*
 * Read the contents of the serialized snapshot to 'dest'.
 */
unsafe fn SnapBuildRestoreContents(fd: c_int, dest: *mut c_void, size: Size, path: *const c_char) {
    pg_func!(SnapBuildRestoreContents);

    let readBytes: c_int;

    pgstat_report_wait_start(WAIT_EVENT_SNAPBUILD_READ);
    /* (the ssize_t result is converted to int) */
    readBytes = read(fd, dest, size) as c_int;
    pgstat_report_wait_end();
    /* (the int is converted to size_t for the comparison) */
    if readBytes as Size != size {
        let save_errno: c_int = *errno();

        CloseTransientFile(fd);

        if readBytes < 0 {
            *errno() = save_errno;
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not read file \"%s\": %m", path)
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg!(
                    "could not read file \"%s\": read %d of %zu",
                    path,
                    readBytes,
                    size
                )
            );
        }
    }
}

/*
 * Remove all serialized snapshots that are not required anymore because no
 * slot can need them. This doesn't actually have to run during a checkpoint,
 * but it's a convenient point to schedule this.
 *
 * NB: We run this during checkpoints even if logical decoding is disabled so
 * we cleanup old slots at some point after it got disabled.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckPointSnapBuild() {
    pg_func!(CheckPointSnapBuild);

    let mut cutoff: XLogRecPtr;
    let redo: XLogRecPtr;
    let snap_dir: *mut DIR;
    let mut snap_de: *mut dirent;
    /* char path[MAXPGPATH + sizeof(PG_LOGICAL_SNAPSHOTS_DIR)]; uninitialized in the C */
    let mut path: [c_char;
        MAXPGPATH as usize + PG_LOGICAL_SNAPSHOTS_DIR.to_bytes_with_nul().len()] =
        [0; MAXPGPATH as usize + PG_LOGICAL_SNAPSHOTS_DIR.to_bytes_with_nul().len()];

    /*
     * We start off with a minimum of the last redo pointer. No new
     * replication slot will start before that, so that's a safe upper bound
     * for removal.
     */
    redo = GetRedoRecPtr();

    /* now check for the restart ptrs from existing slots */
    cutoff = ReplicationSlotsComputeLogicalRestartLSN();

    /* don't start earlier than the restart lsn */
    if redo < cutoff {
        cutoff = redo;
    }

    snap_dir = AllocateDir(PG_LOGICAL_SNAPSHOTS_DIR.as_ptr());
    loop {
        snap_de = ReadDir(snap_dir, PG_LOGICAL_SNAPSHOTS_DIR.as_ptr());
        if snap_de.is_null() {
            break;
        }

        /* uninitialized in the C; sscanf() sets both on success */
        let mut hi: uint32 = 0;
        /* uninitialized in the C; sscanf() sets both on success */
        let mut lo: uint32 = 0;
        let lsn: XLogRecPtr;
        let de_type: PGFileType;

        if strcmp((*snap_de).d_name.as_ptr(), c".".as_ptr()) == 0
            || strcmp((*snap_de).d_name.as_ptr(), c"..".as_ptr()) == 0
        {
            continue;
        }

        snprintf!(
            path.as_mut_ptr(),
            size_of_val(&path),
            "%s/%s",
            PG_LOGICAL_SNAPSHOTS_DIR.as_ptr(),
            (*snap_de).d_name.as_ptr()
        );
        de_type = get_dirent_type(path.as_ptr(), snap_de, false, DEBUG1);

        if de_type != PGFILETYPE_ERROR && de_type != PGFILETYPE_REG {
            elog!(DEBUG1, "only regular files expected: %s", path.as_ptr());
            continue;
        }

        /*
         * temporary filenames from SnapBuildSerialize() include the LSN and
         * everything but are postfixed by .$pid.tmp. We can just remove them
         * the same as other files because there can be none that are
         * currently being written that are older than cutoff.
         *
         * We just log a message if a file doesn't fit the pattern, it's
         * probably some editors lock/state file or similar...
         */
        if sscanf(
            (*snap_de).d_name.as_ptr(),
            c"%X-%X.snap".as_ptr(),
            &raw mut hi,
            &raw mut lo,
        ) != 2
        {
            ereport!(
                LOG,
                errmsg!("could not parse file name \"%s\"", path.as_ptr())
            );
            continue;
        }

        lsn = ((hi as uint64) << 32) | lo as uint64;

        /* check whether we still need it */
        if lsn < cutoff || !XLogRecPtrIsValid(cutoff) {
            elog!(DEBUG1, "removing snapbuild snapshot %s", path.as_ptr());

            /*
             * It's not particularly harmful, though strange, if we can't
             * remove the file here. Don't prevent the checkpoint from
             * completing, that'd be a cure worse than the disease.
             */
            if unlink(path.as_ptr()) < 0 {
                ereport!(
                    LOG,
                    errcode_for_file_access(),
                    errmsg!("could not remove file \"%s\": %m", path.as_ptr())
                );
                continue;
            }
        }
    }
    FreeDir(snap_dir);
}

/*
 * Check if a logical snapshot at the specified point has been serialized.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SnapBuildSnapshotExists(lsn: XLogRecPtr) -> bool {
    pg_func!(SnapBuildSnapshotExists);

    /* uninitialized in the C; sprintf() fills it */
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let ret: c_int;
    let mut stat_buf: MaybeUninit<stat> = MaybeUninit::uninit();

    sprintf!(
        path.as_mut_ptr(),
        "%s/%X-%X.snap",
        PG_LOGICAL_SNAPSHOTS_DIR.as_ptr(),
        /* LSN_FORMAT_ARGS(lsn) */
        (lsn >> 32) as uint32,
        lsn as uint32
    );

    ret = stat(path.as_ptr(), stat_buf.as_mut_ptr());

    if ret != 0 && *errno() != ENOENT {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not stat file \"%s\": %m", path.as_ptr())
        );
    }

    ret == 0
}
