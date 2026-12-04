/* -------------------------------------------------------------------------
 *
 * decode.rs
 *		This module decodes WAL records read using xlogreader.h's APIs for the
 *		purpose of logical decoding by passing information to the
 *		reorderbuffer module (containing the actual changes) and to the
 *		snapbuild module to build a fitting catalog snapshot (to be able to
 *		properly decode the changes in the reorderbuffer).
 *
 * NOTE:
 *		This basically tries to handle all low level xlog stuff for
 *		reorderbuffer.c and snapbuild.c. There's some minor leakage where a
 *		specific record's struct is used to pass data along, but those just
 *		happen to contain the right amount of data in a convenient
 *		format. There isn't and shouldn't be much intelligence about the
 *		contents of records in here except turning them into a more usable
 *		format.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/replication/logical/decode.rs
 *
 * Ported from decode.c.
 *
 * -------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(LogicalDecodingProcessRecord(_, _));
pg_check_decl!(xlog_decode(_, _));
pg_check_decl!(xact_decode(_, _));
pg_check_decl!(standby_decode(_, _));
pg_check_decl!(heap2_decode(_, _));
pg_check_decl!(heap_decode(_, _));
pg_check_decl!(logicalmsg_decode(_, _));

/* individual record(group)'s handlers */
/*
 * static void DecodeInsert(LogicalDecodingContext *ctx, XLogRecordBuffer *buf);
 * static void DecodeUpdate(LogicalDecodingContext *ctx, XLogRecordBuffer *buf);
 * static void DecodeDelete(LogicalDecodingContext *ctx, XLogRecordBuffer *buf);
 * static void DecodeTruncate(LogicalDecodingContext *ctx, XLogRecordBuffer *buf);
 * static void DecodeMultiInsert(LogicalDecodingContext *ctx, XLogRecordBuffer *buf);
 * static void DecodeSpecConfirm(LogicalDecodingContext *ctx, XLogRecordBuffer *buf);
 *
 * static void DecodeCommit(LogicalDecodingContext *ctx, XLogRecordBuffer *buf,
 *						 xl_xact_parsed_commit *parsed, TransactionId xid,
 *						 bool two_phase);
 * static void DecodeAbort(LogicalDecodingContext *ctx, XLogRecordBuffer *buf,
 *						xl_xact_parsed_abort *parsed, TransactionId xid,
 *						bool two_phase);
 * static void DecodePrepare(LogicalDecodingContext *ctx, XLogRecordBuffer *buf,
 *						  xl_xact_parsed_prepare *parsed);
 */

/* common function to decode tuples */
/* static void DecodeXLogTuple(char *data, Size len, HeapTuple tuple); */

/* helper functions for decoding transactions */
/*
 * static inline bool FilterPrepare(LogicalDecodingContext *ctx,
 *								 TransactionId xid, const char *gid);
 * static bool DecodeTXNNeedSkip(LogicalDecodingContext *ctx,
 *							  XLogRecordBuffer *buf, Oid txn_dbid,
 *							  ReplOriginId origin_id);
 */

/*
 * Take every XLogReadRecord()ed record and perform the actions required to
 * decode it using the output plugin already setup in the logical decoding
 * context.
 *
 * NB: Note that every record's xid needs to be processed by reorderbuffer
 * (xids contained in the content of records are not relevant for this rule).
 * That means that for records which'd otherwise not go through the
 * reorderbuffer ReorderBufferProcessXid() has to be called. We don't want to
 * call ReorderBufferProcessXid for each record type by default, because
 * e.g. empty xacts can be handled more efficiently if there's no previous
 * state for them.
 *
 * We also support the ability to fast forward thru records, skipping some
 * record types completely - see individual record types for details.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LogicalDecodingProcessRecord(
    ctx: *mut LogicalDecodingContext,
    record: *mut XLogReaderState,
) {
    /* uninitialized in the C; every field is assigned below */
    let mut buf: XLogRecordBuffer = zeroed();
    let txid: TransactionId;
    let rmgr: RmgrData;

    buf.origptr = (*(*ctx).reader).ReadRecPtr;
    buf.endptr = (*(*ctx).reader).EndRecPtr;
    buf.record = record;

    txid = XLogRecGetTopXid(record);

    /*
     * If the top-level xid is valid, we need to assign the subxact to the
     * top-level xact. We need to do this for all records, hence we do it
     * before the switch.
     */
    if TransactionIdIsValid(txid) {
        ReorderBufferAssignChild((*ctx).reorder, txid, XLogRecGetXid(record), buf.origptr);
    }

    rmgr = GetRmgr(XLogRecGetRmid(record));

    if rmgr.rm_decode.is_some() {
        rmgr.rm_decode.unwrap_unchecked()(ctx, &raw mut buf);
    } else {
        /* just deal with xid, and done */
        ReorderBufferProcessXid((*ctx).reorder, XLogRecGetXid(record), buf.origptr);
    }
}

/*
 * Handle rmgr XLOG_ID records for LogicalDecodingProcessRecord().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xlog_decode(ctx: *mut LogicalDecodingContext, buf: *mut XLogRecordBuffer) {
    pg_func!(xlog_decode);
    let builder: *mut SnapBuild = (*ctx).snapshot_builder;
    /* (the int result of the & is converted to uint8) */
    let info: uint8 = (XLogRecGetInfo((*buf).record) as c_int & !XLR_INFO_MASK) as uint8;

    ReorderBufferProcessXid((*ctx).reorder, XLogRecGetXid((*buf).record), (*buf).origptr);

    match info as c_int {
        /* this is also used in END_OF_RECOVERY checkpoints */
        XLOG_CHECKPOINT_SHUTDOWN | XLOG_END_OF_RECOVERY => {
            SnapBuildSerializationPoint(builder, (*buf).origptr);
        }
        XLOG_CHECKPOINT_ONLINE => {

            /*
             * a RUNNING_XACTS record will have been logged near to this, we
             * can restart from there.
             */
        }
        XLOG_LOGICAL_DECODING_STATUS_CHANGE => {
            let mut logical_decoding: bool = false;

            memcpy(
                (&raw mut logical_decoding).cast::<c_void>(),
                XLogRecGetData((*buf).record) as *const c_void,
                size_of::<bool>(),
            );

            /*
             * Error out as we should not decode this WAL record.
             *
             * Logical decoding is disabled, and existing logical slots on
             * the standby are invalidated when this WAL record is
             * replayed. No logical decoder can process this WAL record
             * until replay completes, and by then the slots are already
             * invalidated. Furthermore, no new logical slots can be
             * created while logical decoding is disabled. This cannot
             * occur even on primary either, since it will not restart
             * with wal_level < replica if any logical slots exist.
             */
            elog!(
                ERROR,
                "unexpected logical decoding status change %d",
                logical_decoding as c_int
            );

            /* break; */
        }
        XLOG_NOOP
        | XLOG_NEXTOID
        | XLOG_SWITCH
        | XLOG_BACKUP_END
        | XLOG_PARAMETER_CHANGE
        | XLOG_RESTORE_POINT
        | XLOG_FPW_CHANGE
        | XLOG_FPI_FOR_HINT
        | XLOG_FPI
        | XLOG_OVERWRITE_CONTRECORD
        | XLOG_CHECKPOINT_REDO => {}
        _ => {
            elog!(
                ERROR,
                "unexpected RM_XLOG_ID record type: %u",
                info as c_uint
            );
        }
    }
}

/*
 * Handle rmgr XACT_ID records for LogicalDecodingProcessRecord().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xact_decode(ctx: *mut LogicalDecodingContext, buf: *mut XLogRecordBuffer) {
    pg_func!(xact_decode);
    let builder: *mut SnapBuild = (*ctx).snapshot_builder;
    let reorder: *mut ReorderBuffer = (*ctx).reorder;
    let r: *mut XLogReaderState = (*buf).record;
    /* (the int result of the & is converted to uint8) */
    let info: uint8 = (XLogRecGetInfo(r) as c_int & XLOG_XACT_OPMASK) as uint8;

    /*
     * If the snapshot isn't yet fully built, we cannot decode anything, so
     * bail out.
     */
    if SnapBuildCurrentState(builder) < SNAPBUILD_FULL_SNAPSHOT {
        return;
    }

    match info as c_int {
        XLOG_XACT_COMMIT | XLOG_XACT_COMMIT_PREPARED => {
            let xlrec: *mut xl_xact_commit;
            let mut parsed: MaybeUninit<xl_xact_parsed_commit> = MaybeUninit::uninit();
            let xid: TransactionId;
            let mut two_phase: bool = false;

            xlrec = XLogRecGetData(r) as *mut xl_xact_commit;
            ParseCommitRecord(XLogRecGetInfo((*buf).record), xlrec, parsed.as_mut_ptr());

            if !TransactionIdIsValid((*parsed.as_ptr()).twophase_xid) {
                xid = XLogRecGetXid(r);
            } else {
                xid = (*parsed.as_ptr()).twophase_xid;
            }

            /*
             * We would like to process the transaction in a two-phase
             * manner iff output plugin supports two-phase commits and
             * doesn't filter the transaction at prepare time.
             */
            if info as c_int == XLOG_XACT_COMMIT_PREPARED {
                two_phase =
                    !(FilterPrepare(ctx, xid, (*parsed.as_mut_ptr()).twophase_gid.as_ptr()));
            }

            DecodeCommit(ctx, buf, parsed.as_mut_ptr(), xid, two_phase);
        }
        XLOG_XACT_ABORT | XLOG_XACT_ABORT_PREPARED => {
            let xlrec: *mut xl_xact_abort;
            let mut parsed: MaybeUninit<xl_xact_parsed_abort> = MaybeUninit::uninit();
            let xid: TransactionId;
            let mut two_phase: bool = false;

            xlrec = XLogRecGetData(r) as *mut xl_xact_abort;
            ParseAbortRecord(XLogRecGetInfo((*buf).record), xlrec, parsed.as_mut_ptr());

            if !TransactionIdIsValid((*parsed.as_ptr()).twophase_xid) {
                xid = XLogRecGetXid(r);
            } else {
                xid = (*parsed.as_ptr()).twophase_xid;
            }

            /*
             * We would like to process the transaction in a two-phase
             * manner iff output plugin supports two-phase commits and
             * doesn't filter the transaction at prepare time.
             */
            if info as c_int == XLOG_XACT_ABORT_PREPARED {
                two_phase =
                    !(FilterPrepare(ctx, xid, (*parsed.as_mut_ptr()).twophase_gid.as_ptr()));
            }

            DecodeAbort(ctx, buf, parsed.as_mut_ptr(), xid, two_phase);
        }
        XLOG_XACT_ASSIGNMENT => {

            /*
             * We assign subxact to the toplevel xact while processing each
             * record if required.  So, we don't need to do anything here. See
             * LogicalDecodingProcessRecord.
             */
        }
        XLOG_XACT_INVALIDATIONS => {
            let xid: TransactionId;
            let invals: *mut xl_xact_invals;

            xid = XLogRecGetXid(r);
            invals = XLogRecGetData(r) as *mut xl_xact_invals;

            /*
             * Execute the invalidations for xid-less transactions,
             * otherwise, accumulate them so that they can be processed at
             * the commit time.
             */
            if TransactionIdIsValid(xid) {
                if !(*ctx).fast_forward {
                    /* (the int nmsgs is converted to the Size parameter) */
                    ReorderBufferAddInvalidations(
                        reorder,
                        xid,
                        (*buf).origptr,
                        (*invals).nmsgs as Size,
                        (&raw mut (*invals).msgs).cast::<SharedInvalidationMessage>(),
                    );
                }
                ReorderBufferXidSetCatalogChanges((*ctx).reorder, xid, (*buf).origptr);
            } else if !(*ctx).fast_forward {
                /* (the int nmsgs is converted to the uint32 parameter) */
                ReorderBufferImmediateInvalidation(
                    (*ctx).reorder,
                    (*invals).nmsgs as uint32,
                    (&raw mut (*invals).msgs).cast::<SharedInvalidationMessage>(),
                );
            }
        }
        XLOG_XACT_PREPARE => {
            let mut parsed: MaybeUninit<xl_xact_parsed_prepare> = MaybeUninit::uninit();
            let xlrec: *mut xl_xact_prepare;

            /* ok, parse it */
            xlrec = XLogRecGetData(r) as *mut xl_xact_prepare;
            ParsePrepareRecord(XLogRecGetInfo((*buf).record), xlrec, parsed.as_mut_ptr());

            /*
             * We would like to process the transaction in a two-phase
             * manner iff output plugin supports two-phase commits and
             * doesn't filter the transaction at prepare time.
             */
            if FilterPrepare(
                ctx,
                (*parsed.as_ptr()).twophase_xid,
                (*parsed.as_mut_ptr()).twophase_gid.as_ptr(),
            ) {
                ReorderBufferProcessXid(reorder, (*parsed.as_ptr()).twophase_xid, (*buf).origptr);
                /* break; (nothing follows the switch) */
                return;
            }

            /*
             * Note that if the prepared transaction has locked [user]
             * catalog tables exclusively then decoding prepare can block
             * till the main transaction is committed because it needs to
             * lock the catalog tables.
             *
             * XXX Now, this can even lead to a deadlock if the prepare
             * transaction is waiting to get it logically replicated for
             * distributed 2PC. This can be avoided by disallowing
             * preparing transactions that have locked [user] catalog
             * tables exclusively but as of now, we ask users not to do
             * such an operation.
             */
            DecodePrepare(ctx, buf, parsed.as_mut_ptr());
        }
        _ => {
            elog!(
                ERROR,
                "unexpected RM_XACT_ID record type: %u",
                info as c_uint
            );
        }
    }
}

/*
 * Handle rmgr STANDBY_ID records for LogicalDecodingProcessRecord().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn standby_decode(
    ctx: *mut LogicalDecodingContext,
    buf: *mut XLogRecordBuffer,
) {
    pg_func!(standby_decode);
    let builder: *mut SnapBuild = (*ctx).snapshot_builder;
    let r: *mut XLogReaderState = (*buf).record;
    /* (the int result of the & is converted to uint8) */
    let info: uint8 = (XLogRecGetInfo(r) as c_int & !XLR_INFO_MASK) as uint8;

    ReorderBufferProcessXid((*ctx).reorder, XLogRecGetXid(r), (*buf).origptr);

    match info as c_int {
        XLOG_RUNNING_XACTS => {
            let running: *mut xl_running_xacts = XLogRecGetData(r) as *mut xl_running_xacts;

            /*
             * Update this decoder's idea of transactions currently
             * running.  In doing so we will determine whether we have
             * reached consistent status.
             */
            SnapBuildProcessRunningXacts(builder, (*buf).origptr, running);

            /*
             * Abort all transactions that we keep track of, that are
             * older than the record's oldestRunningXid. This is the most
             * convenient spot for doing so since, in contrast to shutdown
             * or end-of-recovery checkpoints, we have information about
             * all running transactions which includes prepared ones,
             * while shutdown checkpoints just know that no non-prepared
             * transactions are in progress.
             */
            ReorderBufferAbortOld((*ctx).reorder, (*running).oldestRunningXid);
        }
        XLOG_STANDBY_LOCK => {}
        XLOG_INVALIDATIONS => {

            /*
             * We are processing the invalidations at the command level via
             * XLOG_XACT_INVALIDATIONS.  So we don't need to do anything here.
             */
        }
        _ => {
            elog!(
                ERROR,
                "unexpected RM_STANDBY_ID record type: %u",
                info as c_uint
            );
        }
    }
}

/*
 * Handle rmgr HEAP2_ID records for LogicalDecodingProcessRecord().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap2_decode(
    ctx: *mut LogicalDecodingContext,
    buf: *mut XLogRecordBuffer,
) {
    pg_func!(heap2_decode);
    /* (the int result of the & is converted to uint8) */
    let info: uint8 = (XLogRecGetInfo((*buf).record) as c_int & XLOG_HEAP_OPMASK) as uint8;
    let xid: TransactionId = XLogRecGetXid((*buf).record);
    let builder: *mut SnapBuild = (*ctx).snapshot_builder;

    ReorderBufferProcessXid((*ctx).reorder, xid, (*buf).origptr);

    /*
     * If we don't have snapshot or we are just fast-forwarding, there is no
     * point in decoding data changes. However, it's crucial to build the base
     * snapshot during fast-forward mode (as is done in
     * SnapBuildProcessChange()) because we require the snapshot's xmin when
     * determining the candidate catalog_xmin for the replication slot. See
     * SnapBuildProcessRunningXacts().
     */
    if SnapBuildCurrentState(builder) < SNAPBUILD_FULL_SNAPSHOT {
        return;
    }

    match info as c_int {
        XLOG_HEAP2_MULTI_INSERT => {
            if SnapBuildProcessChange(builder, xid, (*buf).origptr)
                && !(*ctx).fast_forward
                && !change_useless_for_repack(buf)
            {
                DecodeMultiInsert(ctx, buf);
            }
        }
        XLOG_HEAP2_NEW_CID => {
            if !(*ctx).fast_forward {
                let xlrec: *mut xl_heap_new_cid;

                xlrec = XLogRecGetData((*buf).record) as *mut xl_heap_new_cid;
                SnapBuildProcessNewCid(builder, xid, (*buf).origptr, xlrec);
            }
        }
        XLOG_HEAP2_REWRITE => {

            /*
             * Although these records only exist to serve the needs of logical
             * decoding, all the work happens as part of crash or archive
             * recovery, so we don't need to do anything here.
             */
        }

        /*
         * Everything else here is just low level physical stuff we're not
         * interested in.
         */
        XLOG_HEAP2_PRUNE_ON_ACCESS
        | XLOG_HEAP2_PRUNE_VACUUM_SCAN
        | XLOG_HEAP2_PRUNE_VACUUM_CLEANUP
        | XLOG_HEAP2_LOCK_UPDATED => {}
        _ => {
            elog!(
                ERROR,
                "unexpected RM_HEAP2_ID record type: %u",
                info as c_uint
            );
        }
    }
}

/*
 * Handle rmgr HEAP_ID records for LogicalDecodingProcessRecord().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_decode(ctx: *mut LogicalDecodingContext, buf: *mut XLogRecordBuffer) {
    pg_func!(heap_decode);
    /* (the int result of the & is converted to uint8) */
    let info: uint8 = (XLogRecGetInfo((*buf).record) as c_int & XLOG_HEAP_OPMASK) as uint8;
    let xid: TransactionId = XLogRecGetXid((*buf).record);
    let builder: *mut SnapBuild = (*ctx).snapshot_builder;

    ReorderBufferProcessXid((*ctx).reorder, xid, (*buf).origptr);

    /*
     * If we don't have snapshot or we are just fast-forwarding, there is no
     * point in decoding data changes. However, it's crucial to build the base
     * snapshot during fast-forward mode (as is done in
     * SnapBuildProcessChange()) because we require the snapshot's xmin when
     * determining the candidate catalog_xmin for the replication slot. See
     * SnapBuildProcessRunningXacts().
     */
    if SnapBuildCurrentState(builder) < SNAPBUILD_FULL_SNAPSHOT {
        return;
    }

    match info as c_int {
        XLOG_HEAP_INSERT => {
            if SnapBuildProcessChange(builder, xid, (*buf).origptr)
                && !(*ctx).fast_forward
                && !change_useless_for_repack(buf)
            {
                DecodeInsert(ctx, buf);
            }
        }

        /*
         * Treat HOT update as normal updates. There is no useful
         * information in the fact that we could make it a HOT update
         * locally and the WAL layout is compatible.
         */
        XLOG_HEAP_HOT_UPDATE | XLOG_HEAP_UPDATE => {
            if SnapBuildProcessChange(builder, xid, (*buf).origptr)
                && !(*ctx).fast_forward
                && !change_useless_for_repack(buf)
            {
                DecodeUpdate(ctx, buf);
            }
        }

        XLOG_HEAP_DELETE => {
            if SnapBuildProcessChange(builder, xid, (*buf).origptr)
                && !(*ctx).fast_forward
                && !change_useless_for_repack(buf)
            {
                DecodeDelete(ctx, buf);
            }
        }

        XLOG_HEAP_TRUNCATE => {
            if SnapBuildProcessChange(builder, xid, (*buf).origptr)
                && !(*ctx).fast_forward
                && !change_useless_for_repack(buf)
            {
                DecodeTruncate(ctx, buf);
            }
        }

        XLOG_HEAP_INPLACE => {

            /*
             * Inplace updates are only ever performed on catalog tuples and
             * can, per definition, not change tuple visibility.  Since we
             * also don't decode catalog tuples, we're not interested in the
             * record's contents.
             */
        }

        XLOG_HEAP_CONFIRM => {
            if SnapBuildProcessChange(builder, xid, (*buf).origptr)
                && !(*ctx).fast_forward
                && !change_useless_for_repack(buf)
            {
                DecodeSpecConfirm(ctx, buf);
            }
        }

        XLOG_HEAP_LOCK => { /* we don't care about row level locks for now */ }

        _ => {
            elog!(
                ERROR,
                "unexpected RM_HEAP_ID record type: %u",
                info as c_uint
            );
            /* break; */
        }
    }
}

/*
 * Ask output plugin whether we want to skip this PREPARE and send
 * this transaction as a regular commit later.
 */
#[inline]
unsafe fn FilterPrepare(
    ctx: *mut LogicalDecodingContext,
    xid: TransactionId,
    gid: *const c_char,
) -> bool {
    /*
     * Skip if decoding of two-phase transactions at PREPARE time is not
     * enabled. In that case, all two-phase transactions are considered
     * filtered out and will be applied as regular transactions at COMMIT
     * PREPARED.
     */
    if !(*ctx).twophase {
        return true;
    }

    /*
     * The filter_prepare callback is optional. When not supplied, all
     * prepared transactions should go through.
     */
    if (*ctx).callbacks.filter_prepare_cb.is_none() {
        return false;
    }

    filter_prepare_cb_wrapper(ctx, xid, gid)
}

#[inline]
unsafe fn FilterByOrigin(ctx: *mut LogicalDecodingContext, origin_id: ReplOriginId) -> bool {
    if (*ctx).callbacks.filter_by_origin_cb.is_none() {
        return false;
    }

    filter_by_origin_cb_wrapper(ctx, origin_id)
}

/*
 * Handle rmgr LOGICALMSG_ID records for LogicalDecodingProcessRecord().
 */
#[unsafe(no_mangle)]
#[allow(clippy::if_same_then_else)] /* the C's two skip tests, both return */
pub unsafe extern "C" fn logicalmsg_decode(
    ctx: *mut LogicalDecodingContext,
    buf: *mut XLogRecordBuffer,
) {
    pg_func!(logicalmsg_decode);
    let builder: *mut SnapBuild = (*ctx).snapshot_builder;
    let r: *mut XLogReaderState = (*buf).record;
    let xid: TransactionId = XLogRecGetXid(r);
    /* (the int result of the & is converted to uint8) */
    let info: uint8 = (XLogRecGetInfo(r) as c_int & !XLR_INFO_MASK) as uint8;
    let origin_id: ReplOriginId = XLogRecGetOrigin(r);
    let mut snapshot: Snapshot = null_mut();
    let message: *mut xl_logical_message;

    if info as c_int != XLOG_LOGICAL_MESSAGE {
        elog!(
            ERROR,
            "unexpected RM_LOGICALMSG_ID record type: %u",
            info as c_uint
        );
    }

    ReorderBufferProcessXid((*ctx).reorder, XLogRecGetXid(r), (*buf).origptr);

    /* If we don't have snapshot, there is no point in decoding messages */
    if SnapBuildCurrentState(builder) < SNAPBUILD_FULL_SNAPSHOT {
        return;
    }

    message = XLogRecGetData(r) as *mut xl_logical_message;

    if (*message).dbId != (*(*ctx).slot).data.database || FilterByOrigin(ctx, origin_id) {
        return;
    }

    if (*message).transactional && !SnapBuildProcessChange(builder, xid, (*buf).origptr) {
        return;
    } else if !(*message).transactional
        && (SnapBuildCurrentState(builder) != SNAPBUILD_CONSISTENT
            || SnapBuildXactNeedsSkip(builder, (*buf).origptr))
    {
        return;
    }

    /*
     * We also skip decoding in fast_forward mode. This check must be last
     * because we don't want to set the processing_required flag unless we
     * have a decodable message.
     */
    if (*ctx).fast_forward {
        /*
         * We need to set processing_required flag to notify the message's
         * existence to the caller. Usually, the flag is set when either the
         * COMMIT or ABORT records are decoded, but this must be turned on
         * here because the non-transactional logical message is decoded
         * without waiting for these records.
         */
        if !(*message).transactional {
            (*ctx).processing_required = true;
        }

        return;
    }

    /*
     * If this is a non-transactional change, get the snapshot we're expected
     * to use. We only get here when the snapshot is consistent, and the
     * change is not meant to be skipped.
     *
     * For transactional changes we don't need a snapshot, we'll use the
     * regular snapshot maintained by ReorderBuffer. We just leave it NULL.
     */
    if !(*message).transactional {
        snapshot = SnapBuildGetOrBuildSnapshot(builder);
    }

    ReorderBufferQueueMessage(
        (*ctx).reorder,
        xid,
        snapshot,
        (*buf).endptr,
        (*message).transactional,
        (&raw const (*message).message).cast::<c_char>(), /* first part of message is
                                                           * prefix */
        (*message).message_size,
        (&raw const (*message).message)
            .cast::<c_char>()
            .wrapping_add((*message).prefix_size),
    );
}

/*
 * Consolidated commit record handling between the different form of commit
 * records.
 *
 * 'two_phase' indicates that caller wants to process the transaction in two
 * phases, first process prepare if not already done and then process
 * commit_prepared.
 */
unsafe fn DecodeCommit(
    ctx: *mut LogicalDecodingContext,
    buf: *mut XLogRecordBuffer,
    parsed: *mut xl_xact_parsed_commit,
    xid: TransactionId,
    two_phase: bool,
) {
    let mut origin_lsn: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    let mut commit_time: TimestampTz = (*parsed).xact_time;
    let origin_id: ReplOriginId = XLogRecGetOrigin((*buf).record);
    let mut i: c_int;

    if (*parsed).xinfo & XACT_XINFO_HAS_ORIGIN != 0 {
        origin_lsn = (*parsed).origin_lsn;
        commit_time = (*parsed).origin_timestamp;
    }

    SnapBuildCommitTxn(
        (*ctx).snapshot_builder,
        (*buf).origptr,
        xid,
        (*parsed).nsubxacts,
        (*parsed).subxacts,
        (*parsed).xinfo,
    );

    /* ----
     * Check whether we are interested in this specific transaction, and tell
     * the reorderbuffer to forget the content of the (sub-)transactions
     * if not.
     *
     * We can't just use ReorderBufferAbort() here, because we need to execute
     * the transaction's invalidations.  This currently won't be needed if
     * we're just skipping over the transaction because currently we only do
     * so during startup, to get to the first transaction the client needs. As
     * we have reset the catalog caches before starting to read WAL, and we
     * haven't yet touched any catalogs, there can't be anything to invalidate.
     * But if we're "forgetting" this commit because it happened in another
     * database, the invalidations might be important, because they could be
     * for shared catalogs and we might have loaded data into the relevant
     * syscaches.
     * ---
     */
    if DecodeTXNNeedSkip(ctx, buf, (*parsed).dbId, origin_id) {
        i = 0;
        while i < (*parsed).nsubxacts {
            ReorderBufferForget(
                (*ctx).reorder,
                *(*parsed).subxacts.offset(i as isize),
                (*buf).origptr,
            );
            i += 1;
        }
        ReorderBufferForget((*ctx).reorder, xid, (*buf).origptr);

        return;
    }

    /* tell the reorderbuffer about the surviving subtransactions */
    i = 0;
    while i < (*parsed).nsubxacts {
        ReorderBufferCommitChild(
            (*ctx).reorder,
            xid,
            *(*parsed).subxacts.offset(i as isize),
            (*buf).origptr,
            (*buf).endptr,
        );
        i += 1;
    }

    /*
     * Send the final commit record if the transaction data is already
     * decoded, otherwise, process the entire transaction.
     */
    if two_phase {
        ReorderBufferFinishPrepared(
            (*ctx).reorder,
            xid,
            (*buf).origptr,
            (*buf).endptr,
            SnapBuildGetTwoPhaseAt((*ctx).snapshot_builder),
            commit_time,
            origin_id,
            origin_lsn,
            (*parsed).twophase_gid.as_mut_ptr(),
            true,
        );
    } else {
        ReorderBufferCommit(
            (*ctx).reorder,
            xid,
            (*buf).origptr,
            (*buf).endptr,
            commit_time,
            origin_id,
            origin_lsn,
        );
    }

    /*
     * Update the decoding stats at transaction prepare/commit/abort.
     * Additionally we send the stats when we spill or stream the changes to
     * avoid losing them in case the decoding is interrupted. It is not clear
     * that sending more or less frequently than this would be better.
     */
    UpdateDecodingStats(ctx);
}

/*
 * Decode PREPARE record. Similar logic as in DecodeCommit.
 *
 * Note that we don't skip prepare even if have detected concurrent abort
 * because it is quite possible that we had already sent some changes before we
 * detect abort in which case we need to abort those changes in the subscriber.
 * To abort such changes, we do send the prepare and then the rollback prepared
 * which is what happened on the publisher-side as well. Now, we can invent a
 * new abort API wherein in such cases we send abort and skip sending prepared
 * and rollback prepared but then it is not that straightforward because we
 * might have streamed this transaction by that time in which case it is
 * handled when the rollback is encountered. It is not impossible to optimize
 * the concurrent abort case but it can introduce design complexity w.r.t
 * handling different cases so leaving it for now as it doesn't seem worth it.
 */
unsafe fn DecodePrepare(
    ctx: *mut LogicalDecodingContext,
    buf: *mut XLogRecordBuffer,
    parsed: *mut xl_xact_parsed_prepare,
) {
    let builder: *mut SnapBuild = (*ctx).snapshot_builder;
    let origin_lsn: XLogRecPtr = (*parsed).origin_lsn;
    let mut prepare_time: TimestampTz = (*parsed).xact_time;
    let origin_id: ReplOriginId = XLogRecGetOrigin((*buf).record);
    let mut i: c_int;
    let xid: TransactionId = (*parsed).twophase_xid;

    if (*parsed).origin_timestamp != 0 {
        prepare_time = (*parsed).origin_timestamp;
    }

    /*
     * Remember the prepare info for a txn so that it can be used later in
     * commit prepared if required. See ReorderBufferFinishPrepared.
     */
    if !ReorderBufferRememberPrepareInfo(
        (*ctx).reorder,
        xid,
        (*buf).origptr,
        (*buf).endptr,
        prepare_time,
        origin_id,
        origin_lsn,
    ) {
        return;
    }

    /* We can't start streaming unless a consistent state is reached. */
    if SnapBuildCurrentState(builder) < SNAPBUILD_CONSISTENT {
        ReorderBufferSkipPrepare((*ctx).reorder, xid);
        return;
    }

    /*
     * Check whether we need to process this transaction. See
     * DecodeTXNNeedSkip for the reasons why we sometimes want to skip the
     * transaction.
     *
     * We can't call ReorderBufferForget as we did in DecodeCommit as the txn
     * hasn't yet been committed, removing this txn before a commit might
     * result in the computation of an incorrect restart_lsn. See
     * SnapBuildProcessRunningXacts. But we need to process cache
     * invalidations if there are any for the reasons mentioned in
     * DecodeCommit.
     */
    if DecodeTXNNeedSkip(ctx, buf, (*parsed).dbId, origin_id) {
        ReorderBufferSkipPrepare((*ctx).reorder, xid);
        ReorderBufferInvalidate((*ctx).reorder, xid, (*buf).origptr);
        return;
    }

    /* Tell the reorderbuffer about the surviving subtransactions. */
    i = 0;
    while i < (*parsed).nsubxacts {
        ReorderBufferCommitChild(
            (*ctx).reorder,
            xid,
            *(*parsed).subxacts.offset(i as isize),
            (*buf).origptr,
            (*buf).endptr,
        );
        i += 1;
    }

    /* replay actions of all transaction + subtransactions in order */
    ReorderBufferPrepare((*ctx).reorder, xid, (*parsed).twophase_gid.as_mut_ptr());

    /*
     * Update the decoding stats at transaction prepare/commit/abort.
     * Additionally we send the stats when we spill or stream the changes to
     * avoid losing them in case the decoding is interrupted. It is not clear
     * that sending more or less frequently than this would be better.
     */
    UpdateDecodingStats(ctx);
}

/*
 * Get the data from the various forms of abort records and pass it on to
 * snapbuild.c and reorderbuffer.c.
 *
 * 'two_phase' indicates to finish prepared transaction.
 */
unsafe fn DecodeAbort(
    ctx: *mut LogicalDecodingContext,
    buf: *mut XLogRecordBuffer,
    parsed: *mut xl_xact_parsed_abort,
    xid: TransactionId,
    two_phase: bool,
) {
    let mut origin_lsn: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    let mut abort_time: TimestampTz = (*parsed).xact_time;
    let origin_id: ReplOriginId = XLogRecGetOrigin((*buf).record);
    let skip_xact: bool;

    if (*parsed).xinfo & XACT_XINFO_HAS_ORIGIN != 0 {
        origin_lsn = (*parsed).origin_lsn;
        abort_time = (*parsed).origin_timestamp;
    }

    /*
     * Check whether we need to process this transaction. See
     * DecodeTXNNeedSkip for the reasons why we sometimes want to skip the
     * transaction.
     */
    skip_xact = DecodeTXNNeedSkip(ctx, buf, (*parsed).dbId, origin_id);

    /*
     * Send the final rollback record for a prepared transaction unless we
     * need to skip it. For non-two-phase xacts, simply forget the xact.
     */
    if two_phase && !skip_xact {
        ReorderBufferFinishPrepared(
            (*ctx).reorder,
            xid,
            (*buf).origptr,
            (*buf).endptr,
            InvalidXLogRecPtr as XLogRecPtr,
            abort_time,
            origin_id,
            origin_lsn,
            (*parsed).twophase_gid.as_mut_ptr(),
            false,
        );
    } else {
        /*
         * Remove tuplecid changes queued by the aborted subtransactions from
         * the toplevel's list.
         */
        ReorderBufferCleanupAbortedTupleCids(
            (*ctx).reorder,
            xid,
            (*parsed).nsubxacts,
            (*parsed).subxacts,
        );

        let mut i: c_int = 0;
        while i < (*parsed).nsubxacts {
            ReorderBufferAbort(
                (*ctx).reorder,
                *(*parsed).subxacts.offset(i as isize),
                (*(*buf).record).EndRecPtr,
                abort_time,
            );
            i += 1;
        }

        ReorderBufferAbort((*ctx).reorder, xid, (*(*buf).record).EndRecPtr, abort_time);
    }

    /* update the decoding stats */
    UpdateDecodingStats(ctx);
}

/*
 * Parse XLOG_HEAP_INSERT (not MULTI_INSERT!) records into tuplebufs.
 *
 * Inserts can contain the new tuple.
 */
unsafe fn DecodeInsert(ctx: *mut LogicalDecodingContext, buf: *mut XLogRecordBuffer) {
    let mut datalen: Size = 0;
    let tupledata: *mut c_char;
    let tuplelen: Size;
    let r: *mut XLogReaderState = (*buf).record;
    let xlrec: *mut xl_heap_insert;
    let change: *mut ReorderBufferChange;
    let mut target_locator: MaybeUninit<RelFileLocator> = MaybeUninit::uninit();

    xlrec = XLogRecGetData(r) as *mut xl_heap_insert;

    /*
     * Ignore insert records without new tuples (this does happen when
     * raw_heap_insert marks the TOAST record as HEAP_INSERT_NO_LOGICAL).
     */
    if (*xlrec).flags as c_int & XLH_INSERT_CONTAINS_NEW_TUPLE == 0 {
        return;
    }

    /* only interested in our database */
    XLogRecGetBlockTag(r, 0, target_locator.as_mut_ptr(), null_mut(), null_mut());
    if (*target_locator.as_ptr()).dbOid != (*(*ctx).slot).data.database {
        return;
    }

    /* output plugin doesn't look for this origin, no need to queue */
    if FilterByOrigin(ctx, XLogRecGetOrigin(r)) {
        return;
    }

    change = ReorderBufferAllocChange((*ctx).reorder);
    if (*xlrec).flags as c_int & XLH_INSERT_IS_SPECULATIVE == 0 {
        (*change).action = REORDER_BUFFER_CHANGE_INSERT;
    } else {
        (*change).action = REORDER_BUFFER_CHANGE_INTERNAL_SPEC_INSERT;
    }
    (*change).origin_id = XLogRecGetOrigin(r);

    memcpy(
        (&raw mut (*change).data.tp.rlocator).cast::<c_void>(),
        target_locator.as_ptr().cast::<c_void>(),
        size_of::<RelFileLocator>(),
    );

    tupledata = XLogRecGetBlockData(r, 0, &raw mut datalen);
    tuplelen = datalen.wrapping_sub(SizeOfHeapHeader);

    (*change).data.tp.newtuple = ReorderBufferAllocTupleBuf((*ctx).reorder, tuplelen);

    DecodeXLogTuple(tupledata, datalen, (*change).data.tp.newtuple);

    (*change).data.tp.clear_toast_afterwards = true;

    /* (the int result of the & is converted to the bool parameter) */
    ReorderBufferQueueChange(
        (*ctx).reorder,
        XLogRecGetXid(r),
        (*buf).origptr,
        change,
        (*xlrec).flags as c_int & XLH_INSERT_ON_TOAST_RELATION != 0,
    );
}

/*
 * Parse XLOG_HEAP_UPDATE and XLOG_HEAP_HOT_UPDATE, which have the same layout
 * in the record, from wal into proper tuplebufs.
 *
 * Updates can possibly contain a new tuple and the old primary key.
 */
unsafe fn DecodeUpdate(ctx: *mut LogicalDecodingContext, buf: *mut XLogRecordBuffer) {
    let r: *mut XLogReaderState = (*buf).record;
    let xlrec: *mut xl_heap_update;
    let change: *mut ReorderBufferChange;
    let mut data: *mut c_char;
    let mut target_locator: MaybeUninit<RelFileLocator> = MaybeUninit::uninit();

    xlrec = XLogRecGetData(r) as *mut xl_heap_update;

    /*
     * Ignore update records without a new tuple. This happens when the update
     * is done on a catalog relation, or when the caller of heap_update()
     * asked for the change not to be decoded, as REPACK (CONCURRENTLY) does
     * for the transient heap.
     */
    if (*xlrec).flags as c_int & XLH_UPDATE_CONTAINS_NEW_TUPLE == 0 {
        return;
    }

    /* only interested in our database */
    XLogRecGetBlockTag(r, 0, target_locator.as_mut_ptr(), null_mut(), null_mut());
    if (*target_locator.as_ptr()).dbOid != (*(*ctx).slot).data.database {
        return;
    }

    /* output plugin doesn't look for this origin, no need to queue */
    if FilterByOrigin(ctx, XLogRecGetOrigin(r)) {
        return;
    }

    change = ReorderBufferAllocChange((*ctx).reorder);
    (*change).action = REORDER_BUFFER_CHANGE_UPDATE;
    (*change).origin_id = XLogRecGetOrigin(r);
    memcpy(
        (&raw mut (*change).data.tp.rlocator).cast::<c_void>(),
        target_locator.as_ptr().cast::<c_void>(),
        size_of::<RelFileLocator>(),
    );

    if (*xlrec).flags as c_int & XLH_UPDATE_CONTAINS_NEW_TUPLE != 0 {
        let mut datalen: Size = 0;
        let tuplelen: Size;

        data = XLogRecGetBlockData(r, 0, &raw mut datalen);

        tuplelen = datalen.wrapping_sub(SizeOfHeapHeader);

        (*change).data.tp.newtuple = ReorderBufferAllocTupleBuf((*ctx).reorder, tuplelen);

        DecodeXLogTuple(data, datalen, (*change).data.tp.newtuple);
    }

    if (*xlrec).flags as c_int & XLH_UPDATE_CONTAINS_OLD != 0 {
        let datalen: Size;
        let tuplelen: Size;

        /* caution, remaining data in record is not aligned */
        data = XLogRecGetData(r).wrapping_add(SizeOfHeapUpdate);
        /* (the uint32 length is converted to size_t for the subtraction) */
        datalen = (XLogRecGetDataLen(r) as Size).wrapping_sub(SizeOfHeapUpdate);
        tuplelen = datalen.wrapping_sub(SizeOfHeapHeader);

        (*change).data.tp.oldtuple = ReorderBufferAllocTupleBuf((*ctx).reorder, tuplelen);

        DecodeXLogTuple(data, datalen, (*change).data.tp.oldtuple);
    }

    (*change).data.tp.clear_toast_afterwards = true;

    ReorderBufferQueueChange(
        (*ctx).reorder,
        XLogRecGetXid(r),
        (*buf).origptr,
        change,
        false,
    );
}

/*
 * Parse XLOG_HEAP_DELETE from wal into proper tuplebufs.
 *
 * Deletes can possibly contain the old primary key.
 */
unsafe fn DecodeDelete(ctx: *mut LogicalDecodingContext, buf: *mut XLogRecordBuffer) {
    let r: *mut XLogReaderState = (*buf).record;
    let xlrec: *mut xl_heap_delete;
    let change: *mut ReorderBufferChange;
    let mut target_locator: MaybeUninit<RelFileLocator> = MaybeUninit::uninit();

    xlrec = XLogRecGetData(r) as *mut xl_heap_delete;

    /*
     * Skip changes that were marked as ignorable at origin.
     *
     * (This is used for changes that affect relations not visible to other
     * transactions, such as the transient table during concurrent repack.)
     */
    if (*xlrec).flags as c_int & XLH_DELETE_NO_LOGICAL != 0 {
        return;
    }

    /* only interested in our database */
    XLogRecGetBlockTag(r, 0, target_locator.as_mut_ptr(), null_mut(), null_mut());
    if (*target_locator.as_ptr()).dbOid != (*(*ctx).slot).data.database {
        return;
    }

    /* output plugin doesn't look for this origin, no need to queue */
    if FilterByOrigin(ctx, XLogRecGetOrigin(r)) {
        return;
    }

    change = ReorderBufferAllocChange((*ctx).reorder);

    if (*xlrec).flags as c_int & XLH_DELETE_IS_SUPER != 0 {
        (*change).action = REORDER_BUFFER_CHANGE_INTERNAL_SPEC_ABORT;
    } else {
        (*change).action = REORDER_BUFFER_CHANGE_DELETE;
    }

    (*change).origin_id = XLogRecGetOrigin(r);

    memcpy(
        (&raw mut (*change).data.tp.rlocator).cast::<c_void>(),
        target_locator.as_ptr().cast::<c_void>(),
        size_of::<RelFileLocator>(),
    );

    /* old primary key stored */
    if (*xlrec).flags as c_int & XLH_DELETE_CONTAINS_OLD != 0 {
        /* (the uint32 length is converted to size_t for the subtraction) */
        let datalen: Size = (XLogRecGetDataLen(r) as Size).wrapping_sub(SizeOfHeapDelete);
        let tuplelen: Size = datalen.wrapping_sub(SizeOfHeapHeader);

        Assert!(XLogRecGetDataLen(r) as Size > (SizeOfHeapDelete + SizeOfHeapHeader));

        (*change).data.tp.oldtuple = ReorderBufferAllocTupleBuf((*ctx).reorder, tuplelen);

        DecodeXLogTuple(
            (xlrec as *mut c_char).wrapping_add(SizeOfHeapDelete),
            datalen,
            (*change).data.tp.oldtuple,
        );
    }

    (*change).data.tp.clear_toast_afterwards = true;

    ReorderBufferQueueChange(
        (*ctx).reorder,
        XLogRecGetXid(r),
        (*buf).origptr,
        change,
        false,
    );
}

/*
 * Parse XLOG_HEAP_TRUNCATE from wal
 */
unsafe fn DecodeTruncate(ctx: *mut LogicalDecodingContext, buf: *mut XLogRecordBuffer) {
    let r: *mut XLogReaderState = (*buf).record;
    let xlrec: *mut xl_heap_truncate;
    let change: *mut ReorderBufferChange;

    xlrec = XLogRecGetData(r) as *mut xl_heap_truncate;

    /* only interested in our database */
    if (*xlrec).dbId != (*(*ctx).slot).data.database {
        return;
    }

    /* output plugin doesn't look for this origin, no need to queue */
    if FilterByOrigin(ctx, XLogRecGetOrigin(r)) {
        return;
    }

    change = ReorderBufferAllocChange((*ctx).reorder);
    (*change).action = REORDER_BUFFER_CHANGE_TRUNCATE;
    (*change).origin_id = XLogRecGetOrigin(r);
    if (*xlrec).flags as c_int & XLH_TRUNCATE_CASCADE != 0 {
        (*change).data.truncate.cascade = true;
    }
    if (*xlrec).flags as c_int & XLH_TRUNCATE_RESTART_SEQS != 0 {
        (*change).data.truncate.restart_seqs = true;
    }
    /* (the uint32 is converted to the Size field) */
    (*change).data.truncate.nrelids = (*xlrec).nrelids as Size;
    /* (the uint32 is converted to the int parameter) */
    (*change).data.truncate.relids =
        ReorderBufferAllocRelids((*ctx).reorder, (*xlrec).nrelids as c_int);
    /* (the uint32 is converted to size_t for the product) */
    memcpy(
        (*change).data.truncate.relids.cast::<c_void>(),
        (&raw const (*xlrec).relids).cast::<c_void>(),
        ((*xlrec).nrelids as usize).wrapping_mul(size_of::<Oid>()),
    );
    ReorderBufferQueueChange(
        (*ctx).reorder,
        XLogRecGetXid(r),
        (*buf).origptr,
        change,
        false,
    );
}

/*
 * Decode XLOG_HEAP2_MULTI_INSERT record into multiple tuplebufs.
 *
 * Currently MULTI_INSERT will always contain the full tuples.
 */
#[allow(clippy::needless_bool_assign)] /* the C's if (...) clear_toast_afterwards = true; else ... = false; */
unsafe fn DecodeMultiInsert(ctx: *mut LogicalDecodingContext, buf: *mut XLogRecordBuffer) {
    let r: *mut XLogReaderState = (*buf).record;
    let xlrec: *mut xl_heap_multi_insert;
    let mut i: c_int;
    let mut data: *mut c_char;
    let tupledata: *mut c_char;
    let mut tuplelen: Size = 0;
    let mut rlocator: MaybeUninit<RelFileLocator> = MaybeUninit::uninit();

    xlrec = XLogRecGetData(r) as *mut xl_heap_multi_insert;

    /*
     * Ignore insert records without new tuples.  This happens when a
     * multi_insert is done on a catalog or on a non-persistent relation.
     */
    if (*xlrec).flags as c_int & XLH_INSERT_CONTAINS_NEW_TUPLE == 0 {
        return;
    }

    /* only interested in our database */
    XLogRecGetBlockTag(r, 0, rlocator.as_mut_ptr(), null_mut(), null_mut());
    if (*rlocator.as_ptr()).dbOid != (*(*ctx).slot).data.database {
        return;
    }

    /* output plugin doesn't look for this origin, no need to queue */
    if FilterByOrigin(ctx, XLogRecGetOrigin(r)) {
        return;
    }

    /*
     * We know that this multi_insert isn't for a catalog, so the block should
     * always have data even if a full-page write of it is taken.
     */
    tupledata = XLogRecGetBlockData(r, 0, &raw mut tuplelen);
    Assert!(!tupledata.is_null());

    data = tupledata;
    i = 0;
    while i < (*xlrec).ntuples as c_int {
        let change: *mut ReorderBufferChange;
        let xlhdr: *mut xl_multi_insert_tuple;
        let datalen: c_int;
        let tuple: HeapTuple;
        let header: HeapTupleHeader;

        change = ReorderBufferAllocChange((*ctx).reorder);
        (*change).action = REORDER_BUFFER_CHANGE_INSERT;
        (*change).origin_id = XLogRecGetOrigin(r);

        memcpy(
            (&raw mut (*change).data.tp.rlocator).cast::<c_void>(),
            rlocator.as_ptr().cast::<c_void>(),
            size_of::<RelFileLocator>(),
        );

        /* (xl_multi_insert_tuple *) SHORTALIGN(data): the same address */
        xlhdr = data.wrapping_add(SHORTALIGN(data as usize).wrapping_sub(data as usize))
            as *mut xl_multi_insert_tuple;
        data = (xlhdr as *mut c_char).wrapping_add(SizeOfMultiInsertTuple);
        /* (the uint16 is converted to int) */
        datalen = (*xlhdr).datalen as c_int;

        /* (the int is converted to the Size parameter) */
        (*change).data.tp.newtuple = ReorderBufferAllocTupleBuf((*ctx).reorder, datalen as Size);

        tuple = (*change).data.tp.newtuple;
        header = (*tuple).t_data;

        /* not a disk based tuple */
        ItemPointerSetInvalid(&raw mut (*tuple).t_self);

        /*
         * We can only figure this out after reassembling the transactions.
         */
        (*tuple).t_tableOid = InvalidOid;

        /* (int + size_t is computed in size_t and converted to the uint32 field) */
        (*tuple).t_len = (datalen as usize).wrapping_add(SizeofHeapTupleHeader) as uint32;

        memset(header.cast::<c_void>(), 0, SizeofHeapTupleHeader);

        memcpy(
            ((*tuple).t_data as *mut c_char)
                .wrapping_add(SizeofHeapTupleHeader)
                .cast::<c_void>(),
            data as *const c_void,
            datalen as usize,
        );
        (*header).t_infomask = (*xlhdr).t_infomask;
        (*header).t_infomask2 = (*xlhdr).t_infomask2;
        (*header).t_hoff = (*xlhdr).t_hoff;

        /*
         * Reset toast reassembly state only after the last row in the last
         * xl_multi_insert_tuple record emitted by one heap_multi_insert()
         * call.
         */
        if (*xlrec).flags as c_int & XLH_INSERT_LAST_IN_MULTI != 0
            && (i + 1) == (*xlrec).ntuples as c_int
        {
            (*change).data.tp.clear_toast_afterwards = true;
        } else {
            (*change).data.tp.clear_toast_afterwards = false;
        }

        ReorderBufferQueueChange(
            (*ctx).reorder,
            XLogRecGetXid(r),
            (*buf).origptr,
            change,
            false,
        );

        /* move to the next xl_multi_insert_tuple entry */
        data = data.wrapping_offset(datalen as isize);
        i += 1;
    }
    Assert!(data == tupledata.wrapping_add(tuplelen));
}

/*
 * Parse XLOG_HEAP_CONFIRM from wal into a confirmation change.
 *
 * This is pretty trivial, all the state essentially already setup by the
 * speculative insertion.
 */
unsafe fn DecodeSpecConfirm(ctx: *mut LogicalDecodingContext, buf: *mut XLogRecordBuffer) {
    let r: *mut XLogReaderState = (*buf).record;
    let change: *mut ReorderBufferChange;
    let mut target_locator: MaybeUninit<RelFileLocator> = MaybeUninit::uninit();

    /* only interested in our database */
    XLogRecGetBlockTag(r, 0, target_locator.as_mut_ptr(), null_mut(), null_mut());
    if (*target_locator.as_ptr()).dbOid != (*(*ctx).slot).data.database {
        return;
    }

    /* output plugin doesn't look for this origin, no need to queue */
    if FilterByOrigin(ctx, XLogRecGetOrigin(r)) {
        return;
    }

    change = ReorderBufferAllocChange((*ctx).reorder);
    (*change).action = REORDER_BUFFER_CHANGE_INTERNAL_SPEC_CONFIRM;
    (*change).origin_id = XLogRecGetOrigin(r);

    memcpy(
        (&raw mut (*change).data.tp.rlocator).cast::<c_void>(),
        target_locator.as_ptr().cast::<c_void>(),
        size_of::<RelFileLocator>(),
    );

    (*change).data.tp.clear_toast_afterwards = true;

    ReorderBufferQueueChange(
        (*ctx).reorder,
        XLogRecGetXid(r),
        (*buf).origptr,
        change,
        false,
    );
}

/*
 * Read a HeapTuple as WAL logged by heap_insert, heap_update and heap_delete
 * (but not by heap_multi_insert) into a tuplebuf.
 *
 * The size 'len' and the pointer 'data' in the record need to be
 * computed outside as they are record specific.
 */
unsafe fn DecodeXLogTuple(data: *mut c_char, len: Size, tuple: HeapTuple) {
    /* only its first SizeOfHeapHeader bytes are copied in, and read */
    let mut xlhdr: MaybeUninit<xl_heap_header> = MaybeUninit::uninit();
    /* (the size_t difference is converted to int) */
    let datalen: c_int = len.wrapping_sub(SizeOfHeapHeader) as c_int;
    let header: HeapTupleHeader;

    Assert!(datalen >= 0);

    /* (int + size_t is computed in size_t and converted to the uint32 field) */
    (*tuple).t_len = (datalen as usize).wrapping_add(SizeofHeapTupleHeader) as uint32;
    header = (*tuple).t_data;

    /* not a disk based tuple */
    ItemPointerSetInvalid(&raw mut (*tuple).t_self);

    /* we can only figure this out after reassembling the transactions */
    (*tuple).t_tableOid = InvalidOid;

    /* data is not stored aligned, copy to aligned storage */
    memcpy(
        xlhdr.as_mut_ptr().cast::<c_void>(),
        data as *const c_void,
        SizeOfHeapHeader,
    );

    memset(header.cast::<c_void>(), 0, SizeofHeapTupleHeader);

    /* (the int is converted to size_t) */
    memcpy(
        ((*tuple).t_data as *mut c_char)
            .wrapping_add(SizeofHeapTupleHeader)
            .cast::<c_void>(),
        data.wrapping_add(SizeOfHeapHeader) as *const c_void,
        datalen as usize,
    );

    (*header).t_infomask = (*xlhdr.as_ptr()).t_infomask;
    (*header).t_infomask2 = (*xlhdr.as_ptr()).t_infomask2;
    (*header).t_hoff = (*xlhdr.as_ptr()).t_hoff;
}

/*
 * Check whether we are interested in this specific transaction.
 *
 * There can be several reasons we might not be interested in this
 * transaction:
 * 1) We might not be interested in decoding transactions up to this
 *	  LSN. This can happen because we previously decoded it and now just
 *	  are restarting or if we haven't assembled a consistent snapshot yet.
 * 2) The transaction happened in another database.
 * 3) The output plugin is not interested in the origin.
 * 4) We are doing fast-forwarding
 */
unsafe fn DecodeTXNNeedSkip(
    ctx: *mut LogicalDecodingContext,
    buf: *mut XLogRecordBuffer,
    txn_dbid: Oid,
    origin_id: ReplOriginId,
) -> bool {
    if SnapBuildXactNeedsSkip((*ctx).snapshot_builder, (*buf).origptr)
        || (txn_dbid != InvalidOid && txn_dbid != (*(*ctx).slot).data.database)
        || FilterByOrigin(ctx, origin_id)
    {
        return true;
    }

    /*
     * We also skip decoding in fast_forward mode. In passing set the
     * processing_required flag to indicate that if it were not for
     * fast_forward mode, processing would have been required.
     */
    if (*ctx).fast_forward {
        (*ctx).processing_required = true;
        return true;
    }

    false
}
