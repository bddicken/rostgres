/*-------------------------------------------------------------------------
 *
 * repack_worker.rs
 *    Implementation of the background worker for ad-hoc logical decoding
 *    during REPACK (CONCURRENTLY).
 *
 *
 * Copyright (c) 2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/repack_worker.rs
 *
 * Ported from repack_worker.c.
 *
 * Port notes.
 *
 * The C's forward declarations of its static functions have no
 * counterpart.  RepackWorkerShutdown is registered with
 * before_shmem_exit(), so it is a private `unsafe extern "C" fn`; nothing
 * compares its address.  XL_ROUTINE(...) is a compound literal
 * (`&(XLogReaderRoutine){...}`); the port builds the same struct in a
 * local and passes its address, which CreateInitDecodingContext copies.
 * LSN_FORMAT_ARGS(lsn) is written out as its two arguments.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(RepackWorkerMain(_));
pg_check_decl!(AmRepackWorker());
pg_check_decl!(change_useless_for_repack(_));

/* #define PGREPACK_PLUGIN   "pgrepack" */
const PGREPACK_PLUGIN: &core::ffi::CStr = c"pgrepack";

/* Is this process a REPACK worker? */
static mut am_repack_worker: bool = false;

/* The WAL segment being decoded. */
static mut repack_current_segment: XLogSegNo = 0;

/*
 * Keep track of the table we're processing, to skip logical decoding of data
 * from other relations.
 */
static mut repacked_rel_locator: RelFileLocator = RelFileLocator {
    spcOid: 0,
    dbOid: 0,
    relNumber: InvalidOid,
};
static mut repacked_rel_toast_locator: RelFileLocator = RelFileLocator {
    spcOid: 0,
    dbOid: 0,
    relNumber: InvalidOid,
};

/* REPACK decoding worker entry point */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RepackWorkerMain(main_arg: Datum) {
    pg_func!(RepackWorkerMain);

    let seg: *mut dsm_segment;
    let mut shared: *mut DecodingWorkerShared;
    let mq: *mut shm_mq;
    let mqh: *mut shm_mq_handle;
    let decoding_ctx: *mut LogicalDecodingContext;
    let sfs: *mut SharedFileSet;
    let snapshot: Snapshot;
    let mut buf = MaybeUninit::<[c_char; 32]>::uninit();

    am_repack_worker = true;

    BackgroundWorkerUnblockSignals();

    seg = dsm_attach(DatumGetUInt32(main_arg));
    if seg.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("could not map dynamic shared memory segment")
        );
    }

    shared = dsm_segment_address(seg) as *mut DecodingWorkerShared;

    /* Arrange to signal the steering process if we exit. */
    before_shmem_exit(Some(RepackWorkerShutdown), PointerGetDatum(seg));

    /*
     * Join locking group - see the comments around the call of
     * start_repack_decoding_worker().
     */
    if !BecomeLockGroupMember(
        GetPGProcByNumber((*shared).backend_proc_number),
        (*shared).backend_pid as c_int,
    ) {
        return; /* The leader is not running anymore. */
    }

    /*
     * Setup a queue to send error messages to the backend that launched this
     * worker.
     */
    mq = BUFFERALIGN((&raw mut (*shared).error_queue).cast::<c_char>() as usize) as *mut c_char
        as *mut shm_mq;
    shm_mq_set_sender(mq, MyProc);
    mqh = shm_mq_attach(mq, seg, null_mut());
    pq_redirect_to_shm_mq(seg, mqh);
    pq_set_parallel_leader((*shared).backend_pid, (*shared).backend_proc_number);

    /*
     * Connect to the database, skipping the connection authorization checks
     * as parallel workers do.  Note that we run as the owner of the table
     * being repacked, who need not be able to log in or connect; the leader
     * checked the invoking user's privileges before starting us.
     */
    BackgroundWorkerInitializeConnectionByOid(
        (*shared).dbid,
        (*shared).roleid,
        (BGWORKER_BYPASS_ALLOWCONN | BGWORKER_BYPASS_ROLELOGINCHECK) as uint32,
    );

    /* Adopt the steering backend's relevant settings. */
    snprintf!(
        buf.as_mut_ptr().cast::<c_char>(),
        size_of::<[c_char; 32]>(),
        "%d",
        (*shared).lock_timeout
    );
    SetConfigOption(
        c"lock_timeout".as_ptr(),
        buf.as_ptr().cast::<c_char>(),
        PGC_SUSET,
        PGC_S_OVERRIDE,
    );
    snprintf!(
        buf.as_mut_ptr().cast::<c_char>(),
        size_of::<[c_char; 32]>(),
        "%d",
        (*shared).transaction_timeout
    );
    SetConfigOption(
        c"transaction_timeout".as_ptr(),
        buf.as_ptr().cast::<c_char>(),
        PGC_SUSET,
        PGC_S_OVERRIDE,
    );
    snprintf!(
        buf.as_mut_ptr().cast::<c_char>(),
        size_of::<[c_char; 32]>(),
        "%d",
        (*shared).temp_file_limit
    );
    SetConfigOption(
        c"temp_file_limit".as_ptr(),
        buf.as_ptr().cast::<c_char>(),
        PGC_SUSET,
        PGC_S_OVERRIDE,
    );

    /*
     * Transaction is needed to open relation, and it also provides us with a
     * resource owner.
     */
    StartTransactionCommand();

    shared = dsm_segment_address(seg) as *mut DecodingWorkerShared;

    /*
     * Not sure the spinlock is needed here - the backend should not change
     * anything in the shared memory until we have serialized the snapshot.
     */
    SpinLockAcquire(&raw mut (*shared).mutex);
    Assert!(!XLogRecPtrIsValid((*shared).lsn_upto));
    sfs = &raw mut (*shared).sfs;
    SpinLockRelease(&raw mut (*shared).mutex);

    SharedFileSetAttach(sfs, seg);

    /*
     * Prepare to capture the concurrent data changes ourselves.
     */
    decoding_ctx = repack_setup_logical_decoding((*shared).relid);

    /* Announce that we're ready. */
    SpinLockAcquire(&raw mut (*shared).mutex);
    (*shared).initialized = true;
    SpinLockRelease(&raw mut (*shared).mutex);
    ConditionVariableSignal(&raw mut (*shared).cv);

    /* There doesn't seem to a nice API to set these */
    XactIsoLevel = XACT_REPEATABLE_READ;
    XactReadOnly = true;

    /* Build the initial snapshot and export it. */
    snapshot = SnapBuildInitialSnapshot((*decoding_ctx).snapshot_builder);
    export_initial_snapshot(snapshot, shared);

    /*
     * Only historic snapshots should be used now. Do not let us restrict the
     * progress of xmin horizon.
     */
    InvalidateCatalogSnapshot();

    loop {
        let stop: bool = decode_concurrent_changes(decoding_ctx, shared);

        if stop {
            break;
        }
    }

    /* Clean up and report termination to our steering process */
    repack_cleanup_logical_decoding(decoding_ctx);
    CommitTransactionCommand();
    pq_putmessage(PqRepackMsg_Terminate as c_char, null_mut(), 0);
}

/*
 * Make sure the repack steering process tries to read from our error queue one
 * more time.  This guards against the case where we exit uncleanly without
 * sending an ErrorResponse to the leader, for example because some code calls
 * proc_exit directly.
 */
unsafe extern "C" fn RepackWorkerShutdown(_code: c_int, arg: Datum) {
    let seg: *mut dsm_segment;
    let shared: *mut DecodingWorkerShared;
    let pid: pid_t;
    let procno: ProcNumber;

    seg = DatumGetPointer(arg) as *mut dsm_segment;
    shared = dsm_segment_address(seg) as *mut DecodingWorkerShared;
    pid = (*shared).backend_pid;
    procno = (*shared).backend_proc_number;

    /*
     * Detach from the shared memory segment before we signal the backend.
     * Detaching also detaches the error message queue, and the backend learns
     * that we are gone by reading that queue when it handles our signal. If
     * we signaled first, the backend could read the queue while it still
     * looks attached, and nothing would make it read again.
     */
    dsm_detach(seg);

    SendProcSignal(pid, PROCSIG_REPACK_MESSAGE, procno);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn AmRepackWorker() -> bool {
    am_repack_worker
}

/*
 * This function is much like pg_create_logical_replication_slot() except that
 * the new slot is neither released (if anyone else could read changes from
 * our slot, we could miss changes other backends do while we copy the
 * existing data into temporary table), nor persisted (it's easier to handle
 * crash by restarting all the work from scratch).
 */
unsafe fn repack_setup_logical_decoding(relid: Oid) -> *mut LogicalDecodingContext {
    let rel: Relation;
    let toastrelid: Oid;
    let ctx: *mut LogicalDecodingContext;
    let mut slotname = MaybeUninit::<[c_char; NAMEDATALEN as usize]>::uninit();
    let dstate: *mut RepackDecodingState;
    let oldcxt: MemoryContext;

    /*
     * REPACK CONCURRENTLY is not allowed in a transaction block, so this
     * should never fire.
     */
    Assert!(!TransactionIdIsValid(GetTopTransactionIdIfAny()));

    /* Make sure we can use logical decoding */
    CheckLogicalDecodingRequirements(true);

    /*
     * Create the replication slot we'll use, and enable logical decoding in
     * case it isn't already on.
     *
     * Make the slot RS_TEMPORARY so that it's removed on ERROR.  A backend
     * cannot execute multiple REPACK commands at a time, so the PID is enough
     * to make the slot name unique.
     */
    snprintf!(
        slotname.as_mut_ptr().cast::<c_char>(),
        NAMEDATALEN as usize,
        "pg_repack_%d",
        MyProcPid
    );
    ReplicationSlotCreate(
        slotname.as_ptr().cast::<c_char>(),
        true,
        RS_TEMPORARY,
        false,
        true,
        false,
        false,
    );
    EnsureLogicalDecodingEnabled();

    /*
     * Set up repacked_rel_locator and repacked_rel_toast_locator, which we
     * use to skip decoding of unrelated relations.  The steering backend
     * already holds ShareUpdateExclusiveLock on both these tables, so we
     * don't need any locks here, other than to avoid relation_open()'s
     * assertion that we hold one.
     */
    rel = table_open(relid, AccessShareLock);
    repacked_rel_locator = (*rel).rd_locator;
    toastrelid = (*(*rel).rd_rel).reltoastrelid;
    if OidIsValid(toastrelid) {
        let toastrel: Relation;

        /* Avoid logical decoding of other TOAST relations. */
        toastrel = table_open(toastrelid, AccessShareLock);
        repacked_rel_toast_locator = (*toastrel).rd_locator;
        table_close(toastrel, AccessShareLock);
    }
    table_close(rel, AccessShareLock);

    /*
     * Set up our logical decoding context.  We initially use the blocking
     * read_local_xlog_page until we find the start point, and switch to the
     * non-blocking interface afterwards.
     */
    /*
     * XL_ROUTINE(.page_read = read_local_xlog_page,
     *            .segment_open = wal_segment_open,
     *            .segment_close = wal_segment_close)
     */
    let mut xl_routine: XLogReaderRoutine = XLogReaderRoutine {
        page_read: Some(read_local_xlog_page),
        segment_open: Some(wal_segment_open),
        segment_close: Some(wal_segment_close),
    };
    ctx = CreateInitDecodingContext(
        PGREPACK_PLUGIN.as_ptr(),
        NIL,
        true,
        true,
        InvalidXLogRecPtr as XLogRecPtr,
        &raw mut xl_routine,
        None,
        None,
        None,
    );

    /* Complete setup of output_writer_private */
    dstate = (*ctx).output_writer_private as *mut RepackDecodingState;
    (*dstate).relid = relid;
    (*dstate).worker_cxt = CurrentMemoryContext;
    (*dstate).worker_resowner = CurrentResourceOwner;

    /* We don't have control on fast_forward, but verify it's sane */
    Assert!(!(*ctx).fast_forward);

    /* Find our decoding starting point. */
    DecodingContextFindStartpoint(ctx);

    /* From this point on, we need non-blocking WAL reads */
    (*(*ctx).reader).routine.page_read = Some(read_local_xlog_page_no_wait);

    /*
     * Initialize repack_current_segment so that we can notice WAL segment
     * boundaries.
     */
    XLByteToSeg(
        (*(*ctx).reader).EndRecPtr,
        &raw mut repack_current_segment,
        wal_segment_size,
    );

    /*
     * Set up our reader private state to let the page-read callback notify
     * when end-of-WAL has been reached.  This lives in the same context as
     * the logical decoding itself.
     */
    oldcxt = MemoryContextSwitchTo((*ctx).context);
    (*(*ctx).reader).private_data =
        palloc0_object::<ReadLocalXLogPageNoWaitPrivate>() as *mut c_void;
    MemoryContextSwitchTo(oldcxt);

    ctx
}

unsafe fn repack_cleanup_logical_decoding(ctx: *mut LogicalDecodingContext) {
    let dstate: *mut RepackDecodingState;

    dstate = (*ctx).output_writer_private as *mut RepackDecodingState;
    if !(*dstate).slot.is_null() {
        ExecDropSingleTupleTableSlot((*dstate).slot);
    }

    FreeDecodingContext(ctx);
    ReplicationSlotDropAcquired(true);
}

/*
 * Make snapshot available to the backend that launched the decoding worker.
 */
unsafe fn export_initial_snapshot(snapshot: Snapshot, shared: *mut DecodingWorkerShared) {
    let mut fname = MaybeUninit::<[c_char; MAXPGPATH as usize]>::uninit();
    let file: *mut BufFile;
    let snap_size: Size;
    let snap_space: *mut c_char;

    snap_size = EstimateSnapshotSpace(snapshot);
    snap_space = palloc(snap_size) as *mut c_char;
    SerializeSnapshot(snapshot, snap_space);

    DecodingWorkerFileName(
        fname.as_mut_ptr().cast::<c_char>(),
        (*shared).relid,
        (*shared).last_exported.wrapping_add(1) as uint32,
    );
    file = BufFileCreateFileSet(&raw mut (*shared).sfs.fs, fname.as_ptr().cast::<c_char>());
    /* To make restoration easier, write the snapshot size first. */
    BufFileWrite(
        file,
        (&raw const snap_size).cast::<c_void>(),
        size_of::<Size>(),
    );
    BufFileWrite(file, snap_space as *const c_void, snap_size);
    BufFileClose(file);
    pfree(snap_space as *mut c_void);

    /* Increase the counter to tell the backend that the file is available. */
    SpinLockAcquire(&raw mut (*shared).mutex);
    (*shared).last_exported = (*shared).last_exported.wrapping_add(1);
    SpinLockRelease(&raw mut (*shared).mutex);
    ConditionVariableSignal(&raw mut (*shared).cv);
}

/*
 * Decode logical changes from the WAL sequence and store them to a file.
 *
 * If true is returned, there is no more work for the worker.
 */
unsafe fn decode_concurrent_changes(
    ctx: *mut LogicalDecodingContext,
    shared: *mut DecodingWorkerShared,
) -> bool {
    pg_func!(decode_concurrent_changes);

    let dstate: *mut RepackDecodingState;
    let mut lsn_upto: XLogRecPtr;
    let mut done: bool;
    let mut fname = MaybeUninit::<[c_char; MAXPGPATH as usize]>::uninit();

    dstate = (*ctx).output_writer_private as *mut RepackDecodingState;

    /* Open the output file. */
    DecodingWorkerFileName(
        fname.as_mut_ptr().cast::<c_char>(),
        (*shared).relid,
        (*shared).last_exported.wrapping_add(1) as uint32,
    );
    (*dstate).file =
        BufFileCreateFileSet(&raw mut (*shared).sfs.fs, fname.as_ptr().cast::<c_char>());

    SpinLockAcquire(&raw mut (*shared).mutex);
    lsn_upto = (*shared).lsn_upto;
    done = (*shared).done;
    SpinLockRelease(&raw mut (*shared).mutex);

    loop {
        let record: *mut XLogRecord;
        /* uninitialized in the C */
        let mut segno_new: XLogSegNo = 0;
        let mut errm: *mut c_char = null_mut();
        let end_lsn: XLogRecPtr;

        CHECK_FOR_INTERRUPTS();

        record = XLogReadRecord((*ctx).reader, &raw mut errm);
        if !record.is_null() {
            LogicalDecodingProcessRecord(ctx, (*ctx).reader);

            /*
             * We want to allow WAL to be recycled while REPACK is running.
             *
             * In normal usage of a replication slot, we need to be very
             * careful not to advance the LSN until it's been confirmed as
             * received by the remote.  In REPACK's case, this is not needed:
             * REPACK will never try to replay the same WAL after a crash, and
             * if there _is_ a crash, the whole REPACK has to be started from
             * scratch anyway.
             *
             * So here we disregard the careful LSN tracking and just move the
             * LSN locations forward to what we've processed.  Note that it
             * would be bogus to move the xmin forward, though, so we don't
             * touch that.
             *
             * This can be done on whatever schedule is convenient, but in
             * order not to cause unnecessary load, we only do it as we cross
             * each WAL segment boundary.
             */
            end_lsn = (*(*ctx).reader).EndRecPtr;
            XLByteToSeg(end_lsn, &raw mut segno_new, wal_segment_size);
            if segno_new != repack_current_segment {
                LogicalIncreaseRestartDecodingForSlot(end_lsn, end_lsn);
                LogicalConfirmReceivedLocation(end_lsn);
                elog!(
                    DEBUG1,
                    "REPACK: confirmed receive location %X/%08X",
                    /* LSN_FORMAT_ARGS(end_lsn) */
                    (end_lsn >> 32) as uint32,
                    end_lsn as uint32
                );
                repack_current_segment = segno_new;
            }
        } else {
            let priv_: *mut ReadLocalXLogPageNoWaitPrivate;

            if !errm.is_null() {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!(
                        "could not read WAL from timeline %u at %X/%08X: %s",
                        (*(*ctx).reader).currTLI,
                        /* LSN_FORMAT_ARGS(ctx->reader->EndRecPtr) */
                        ((*(*ctx).reader).EndRecPtr >> 32) as uint32,
                        (*(*ctx).reader).EndRecPtr as uint32,
                        errm
                    )
                );
            }

            /*
             * In the decoding loop we do not want to get blocked when there
             * is no more WAL available, otherwise the loop would become
             * uninterruptible.
             */
            priv_ = (*(*ctx).reader).private_data as *mut ReadLocalXLogPageNoWaitPrivate;
            if (*priv_).end_of_wal {
                /* Do not miss the end of WAL condition next time. */
                (*priv_).end_of_wal = false;
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATA_CORRUPTED),
                    errmsg!("could not read WAL record")
                );
            }
        }

        /*
         * Whether we could read new record or not, keep checking if
         * 'lsn_upto' was specified.
         */
        if !XLogRecPtrIsValid(lsn_upto) {
            SpinLockAcquire(&raw mut (*shared).mutex);
            lsn_upto = (*shared).lsn_upto;
            /* 'done' should be set at the same time as 'lsn_upto' */
            done = (*shared).done;
            SpinLockRelease(&raw mut (*shared).mutex);
        }
        if XLogRecPtrIsValid(lsn_upto) && (*(*ctx).reader).EndRecPtr >= lsn_upto {
            break;
        }

        if record.is_null() {
            let mut timeout: c_int = 0;
            let res: WaitLSNResult;

            /*
             * Before we retry reading, wait until new WAL is flushed.
             *
             * There is a race condition such that the backend executing
             * REPACK determines 'lsn_upto', but before it sets the shared
             * variable, we reach the end of WAL. In that case we'd need to
             * wait until the next WAL flush (unrelated to REPACK). Although
             * that should not be a problem in a busy system, it might be
             * noticeable in other cases, including regression tests (which
             * are not necessarily executed in parallel). Therefore it makes
             * sense to use timeout.
             *
             * If lsn_upto is valid, WAL records having LSN lower than that
             * should already have been flushed to disk.
             */
            if !XLogRecPtrIsValid(lsn_upto) {
                timeout = 100;
            }
            res = WaitForLSN(
                WAIT_LSN_TYPE_PRIMARY_FLUSH,
                (*(*ctx).reader).EndRecPtr.wrapping_add(1),
                timeout,
            );
            if res != WAIT_LSN_RESULT_SUCCESS && res != WAIT_LSN_RESULT_TIMEOUT {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INTERNAL_ERROR),
                    errmsg!("waiting for WAL failed")
                );
            }
        }
    }

    /*
     * Close the file so we can make it available to the backend.
     */
    BufFileClose((*dstate).file);
    (*dstate).file = null_mut();
    SpinLockAcquire(&raw mut (*shared).mutex);
    (*shared).lsn_upto = InvalidXLogRecPtr as XLogRecPtr;
    (*shared).last_exported = (*shared).last_exported.wrapping_add(1);
    SpinLockRelease(&raw mut (*shared).mutex);
    ConditionVariableSignal(&raw mut (*shared).cv);

    done
}

/*
 * Does the WAL record contain a data change that this backend does not need
 * to decode on behalf of REPACK (CONCURRENTLY)?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn change_useless_for_repack(buf: *mut XLogRecordBuffer) -> bool {
    let r: *mut XLogReaderState = (*buf).record;
    /* uninitialized in the C; filled in by XLogRecGetBlockTagExtended */
    let mut locator: RelFileLocator = RelFileLocator {
        spcOid: 0,
        dbOid: 0,
        relNumber: 0,
    };

    /* TOAST locator should not be set unless the main is. */
    Assert!(
        !OidIsValid(repacked_rel_toast_locator.relNumber)
            || OidIsValid(repacked_rel_locator.relNumber)
    );

    /*
     * Backends not involved in REPACK (CONCURRENTLY) should not do the
     * filtering.
     */
    if !OidIsValid(repacked_rel_locator.relNumber) {
        return false;
    }

    /*
     * If the record does not contain the block 0, it's probably not INSERT /
     * UPDATE / DELETE. In any case, we do not have enough information to
     * filter the change out.
     */
    if !XLogRecGetBlockTagExtended(r, 0, &raw mut locator, null_mut(), null_mut(), null_mut()) {
        return false;
    }

    /*
     * Decode the change if it belongs to the table we are repacking, or if it
     * belongs to its TOAST relation.
     */
    if RelFileLocatorEquals(locator, repacked_rel_locator) {
        return false;
    }
    if OidIsValid(repacked_rel_toast_locator.relNumber)
        && RelFileLocatorEquals(locator, repacked_rel_toast_locator)
    {
        return false;
    }

    /* Filter out changes of other tables. */
    true
}
