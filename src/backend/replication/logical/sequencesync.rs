/*-------------------------------------------------------------------------
 * sequencesync.rs
 *	  PostgreSQL logical replication: sequence synchronization
 *
 * Copyright (c) 2025-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/replication/logical/sequencesync.rs
 *
 * Ported from sequencesync.c.
 *
 * NOTES
 *	  This file contains code for sequence synchronization for
 *	  logical replication.
 *
 * Sequences requiring synchronization are tracked in the pg_subscription_rel
 * catalog.
 *
 * Sequences to be synchronized will be added with state INIT when either of
 * the following commands is executed:
 * CREATE SUBSCRIPTION
 * ALTER SUBSCRIPTION ... REFRESH PUBLICATION
 *
 * Executing the following command resets all sequences in the subscription to
 * state INIT, triggering re-synchronization:
 * ALTER SUBSCRIPTION ... REFRESH SEQUENCES
 *
 * The apply worker periodically scans pg_subscription_rel for sequences in
 * INIT state. When such sequences are found, it spawns a sequencesync worker
 * to handle synchronization.
 *
 * A single sequencesync worker is responsible for synchronizing all sequences.
 * It begins by retrieving the list of sequences that are flagged for
 * synchronization, i.e., those in the INIT state. These sequences are then
 * processed in batches, allowing multiple entries to be synchronized within a
 * single transaction. The worker fetches the current sequence values and page
 * LSNs from the remote publisher, updates the corresponding sequences on the
 * local subscriber, and finally marks each sequence as READY upon successful
 * synchronization.
 *
 * Sequence state transitions follow this pattern:
 *   INIT -> READY
 *
 * To avoid creating too many transactions, up to MAX_SEQUENCES_SYNC_PER_BATCH
 * sequences are synchronized per transaction. The locks on the sequence
 * relation will be periodically released at each transaction commit.
 *
 * XXX: We didn't choose launcher process to maintain the launch of sequencesync
 * worker as it didn't have database connection to access the sequences from the
 * pg_subscription_rel system catalog that need to be synchronized.
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::zeroed;
use core::ptr::{null_mut, read_volatile, write_volatile};

use pg_sys::libc::strcmp;
use pg_sys::*;

pg_check_decl!(ProcessSequencesForSync());
pg_check_decl!(SequenceSyncWorkerMain(_));

const REMOTE_SEQ_COL_COUNT: c_int = 11;

/*
 * typedef enum CopySeqResult
 *
 * (A C enum whose values are all nonnegative: its type is unsigned int, as
 * the compilers Postgres supports choose.)
 */
type CopySeqResult = c_uint;
const COPYSEQ_SUCCESS: CopySeqResult = 0;
const COPYSEQ_MISMATCH: CopySeqResult = 1;
const COPYSEQ_SUBSCRIBER_INSUFFICIENT_PERM: CopySeqResult = 2;
const COPYSEQ_PUBLISHER_INSUFFICIENT_PERM: CopySeqResult = 3;
const COPYSEQ_SKIPPED: CopySeqResult = 4;
const COPYSEQ_NOT_SUBSCRIBED: CopySeqResult = 5;

static mut seqinfos: *mut List = NIL;

/*
 * Apply worker determines if sequence synchronization is needed.
 *
 * Start a sequencesync worker if one is not already running. The active
 * sequencesync worker will handle all pending sequence synchronization. If any
 * sequences remain unsynchronized after it exits, a new worker can be started
 * in the next iteration.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcessSequencesForSync() {
    let sequencesync_worker: *mut LogicalRepWorker;
    let nsyncworkers: c_int;
    let mut has_pending_sequences: bool = false; /* uninitialized in the C */
    let mut started_tx: bool = false; /* uninitialized in the C */

    FetchRelationStates(
        null_mut(),
        &raw mut has_pending_sequences,
        &raw mut started_tx,
    );

    if started_tx {
        CommitTransactionCommand();
        pgstat_report_stat(true);
    }

    if !has_pending_sequences {
        return;
    }

    LWLockAcquire(LogicalRepWorkerLock(), LW_SHARED);

    /* Check if there is a sequencesync worker already running? */
    sequencesync_worker = logicalrep_worker_find(
        WORKERTYPE_SEQUENCESYNC,
        (*MyLogicalRepWorker).subid,
        InvalidOid,
        true,
    );
    if !sequencesync_worker.is_null() {
        LWLockRelease(LogicalRepWorkerLock());
        return;
    }

    /*
     * Count running sync workers for this subscription, while we have the
     * lock.
     */
    nsyncworkers = logicalrep_sync_worker_count((*MyLogicalRepWorker).subid);
    LWLockRelease(LogicalRepWorkerLock());

    /*
     * It is okay to read/update last_seqsync_start_time here in apply worker
     * as we have already ensured that sync worker doesn't exist.
     */
    launch_sync_worker(
        WORKERTYPE_SEQUENCESYNC,
        nsyncworkers,
        InvalidOid,
        &raw mut (*MyLogicalRepWorker).last_seqsync_start_time,
    );
}

/*
 * get_sequences_string
 *
 * Build a comma-separated string of schema-qualified sequence names
 * for the given list of sequence indexes.
 */
unsafe fn get_sequences_string(seqindexes: *mut List, buf: StringInfo) {
    resetStringInfo(buf);
    foreach_int!(seqidx, seqidx__state, seqindexes, {
        let seqinfo: *mut LogicalRepSequenceInfo =
            list_nth(seqinfos, seqidx) as *mut LogicalRepSequenceInfo;

        if (*buf).len > 0 {
            appendStringInfoString(buf, c", ".as_ptr());
        }

        appendStringInfo!(buf, "\"%s.%s\"", (*seqinfo).nspname, (*seqinfo).seqname);
    });
}

/*
 * Error callback to give more context info about the sequence being
 * synchronized.
 *
 * A static function, but stored in an ErrorContextCallback, so it has the C
 * ABI.
 */
unsafe extern "C" fn sequence_sync_error_callback(arg: *mut c_void) {
    let seqinfo: *mut LogicalRepSequenceInfo = *(arg as *mut *mut LogicalRepSequenceInfo);

    if seqinfo.is_null() {
        return;
    }

    errcontext!(
        "synchronizing sequence \"%s.%s\" for subscription \"%s\"",
        (*seqinfo).nspname,
        (*seqinfo).seqname,
        (*MySubscription).name
    );
}

/*
 * report_sequence_errors
 *
 * Report discrepancies found during sequence synchronization between
 * the publisher and subscriber. Emits warnings for:
 * a) mismatched definitions or concurrent rename
 * b) insufficient privileges on the subscriber
 * c) insufficient privileges on the publisher
 * d) missing sequences on the publisher
 * Then raises an ERROR to indicate synchronization failure.
 */
unsafe fn report_sequence_errors(
    mismatched_seqs_idx: *mut List,
    sub_insuffperm_seqs_idx: *mut List,
    pub_insuffperm_seqs_idx: *mut List,
    missing_seqs_idx: *mut List,
) {
    pg_func!(report_sequence_errors);
    let mut seqstr: StringInfoData = zeroed(); /* uninitialized in the C */

    /* Quick exit if there are no errors to report */
    if mismatched_seqs_idx.is_null()
        && sub_insuffperm_seqs_idx.is_null()
        && pub_insuffperm_seqs_idx.is_null()
        && missing_seqs_idx.is_null()
    {
        return;
    }

    initStringInfo(&raw mut seqstr);

    if !mismatched_seqs_idx.is_null() {
        get_sequences_string(mismatched_seqs_idx, &raw mut seqstr);
        /* (the int count is converted to the unsigned long parameter) */
        ereport!(
            WARNING,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg_plural!(
                "mismatched or renamed sequence on subscriber (%s)",
                "mismatched or renamed sequences on subscriber (%s)",
                list_length(mismatched_seqs_idx) as c_ulong,
                seqstr.data
            )
        );
    }

    if !sub_insuffperm_seqs_idx.is_null() {
        get_sequences_string(sub_insuffperm_seqs_idx, &raw mut seqstr);

        /*
         * With run_as_owner enabled, sequence synchronization runs as the
         * subscription owner, so a missing UPDATE privilege should be granted
         * to that role. Otherwise, the worker switches to the sequence owner
         * before checking privileges, so no useful GRANT hint can be
         * provided.
         */
        ereport!(
            WARNING,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg_plural!(
                "insufficient privileges on subscriber sequence (%s)",
                "insufficient privileges on subscriber sequences (%s)",
                list_length(sub_insuffperm_seqs_idx) as c_ulong,
                seqstr.data
            ),
            if (*MySubscription).runasowner {
                errhint_plural!(
                    "Grant UPDATE on the sequence to the subscription owner on the subscriber.",
                    "Grant UPDATE on the sequences to the subscription owner on the subscriber.",
                    list_length(sub_insuffperm_seqs_idx) as c_ulong
                )
            } else {
                0
            }
        );
    }

    if !pub_insuffperm_seqs_idx.is_null() {
        get_sequences_string(pub_insuffperm_seqs_idx, &raw mut seqstr);
        ereport!(
            WARNING,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg_plural!(
                "insufficient privileges on publisher sequence (%s)",
                "insufficient privileges on publisher sequences (%s)",
                list_length(pub_insuffperm_seqs_idx) as c_ulong,
                seqstr.data
            ),
            errhint_plural!(
                "Grant SELECT on the sequence to the role used for the replication connection on the publisher.",
                "Grant SELECT on the sequences to the role used for the replication connection on the publisher.",
                list_length(pub_insuffperm_seqs_idx) as c_ulong
            )
        );
    }

    if !missing_seqs_idx.is_null() {
        get_sequences_string(missing_seqs_idx, &raw mut seqstr);
        ereport!(
            WARNING,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg_plural!(
                "missing sequence on publisher (%s)",
                "missing sequences on publisher (%s)",
                list_length(missing_seqs_idx) as c_ulong,
                seqstr.data
            )
        );
    }

    ereport!(
        ERROR,
        errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
        errmsg!(
            "logical replication sequence synchronization failed for subscription \"%s\"",
            (*MySubscription).name
        )
    );
}

/*
 * get_and_validate_seq_info
 *
 * Extracts remote sequence information from the tuple slot received from the
 * publisher, and validates it against the corresponding local sequence
 * definition.
 */
unsafe fn get_and_validate_seq_info(
    slot: *mut TupleTableSlot,
    sequence_rel: *mut Relation,
    seqinfo: *mut *mut LogicalRepSequenceInfo,
    seqidx: *mut c_int,
) -> CopySeqResult {
    pg_func!(get_and_validate_seq_info);
    let mut isnull: bool = false; /* uninitialized in the C */
    let mut col: c_int = 0;
    let mut datum: Datum;
    let remote_has_select_priv: bool;
    let remote_typid: Oid;
    let remote_start: int64;
    let remote_increment: int64;
    let remote_min: int64;
    let remote_max: int64;
    let remote_cycle: bool;
    let mut result: CopySeqResult = COPYSEQ_SUCCESS;
    let tup: HeapTuple;
    let local_seq: Form_pg_sequence;
    let seqinfo_local: *mut LogicalRepSequenceInfo;

    col += 1;
    *seqidx = DatumGetInt32(slot_getattr(slot, col, &raw mut isnull));
    Assert!(!isnull);

    /*
     * The publisher only echoes back an index that we put in the VALUES list,
     * so this should always identify an entry of seqinfos. Check it anyway
     * before using it as a list subscript, since list_nth() does not
     * bounds-check on non-assert builds and we would then write the remote
     * sequence state through a pointer fetched from beyond the list.
     *
     * This only keeps the subscript inside the list. An index that is wrong
     * but still in range is not detected, and cannot be; the sequence it
     * points at then receives another sequence's data. That is the same kind
     * of damage as the publisher reporting a wrong value in any other column,
     * and is likewise beyond what we can check.
     */
    if *seqidx < 0 || *seqidx >= list_length(seqinfos) {
        elog!(
            ERROR,
            "invalid sequence index %d received from the publisher",
            *seqidx
        );
    }

    /* Identify the corresponding local sequence for the given index. */
    seqinfo_local = list_nth(seqinfos, *seqidx) as *mut LogicalRepSequenceInfo;
    *seqinfo = seqinfo_local;

    /*
     * has_sequence_privilege() itself returns NULL, rather than false, when
     * the sequence has been dropped concurrently after it was identified in
     * the catalog snapshot (see has_sequence_privilege_id()). Treat that as a
     * missing sequence on the publisher.
     */
    col += 1;
    datum = slot_getattr(slot, col, &raw mut isnull);
    if isnull {
        return COPYSEQ_SKIPPED;
    }

    remote_has_select_priv = DatumGetBool(datum);

    /*
     * The remote sequence state can be NULL if the publisher lacks the
     * required privileges or if the sequence was dropped concurrently after
     * it was identified in the catalog snapshot (see pg_get_sequence_data()).
     */
    col += 1;
    datum = slot_getattr(slot, col, &raw mut isnull);
    if isnull {
        /*
         * The sequence was dropped concurrently after it was identified in
         * the catalog snapshot. Treat it as skipped (and, since it no longer
         * exists on the publisher, ultimately missing).
         */
        if remote_has_select_priv {
            return COPYSEQ_SKIPPED;
        }

        /*
         * The publisher lacks the SELECT privilege required by
         * pg_get_sequence_data(). Since has_sequence_privilege() returned
         * false, not NULL, do not classify this sequence as missing on the
         * publisher.
         */
        (*seqinfo_local).found_on_pub = true;
        return COPYSEQ_PUBLISHER_INSUFFICIENT_PERM;
    }

    (*seqinfo_local).last_value = DatumGetInt64(datum);

    col += 1;
    (*seqinfo_local).is_called = DatumGetBool(slot_getattr(slot, col, &raw mut isnull));
    Assert!(!isnull);

    col += 1;
    (*seqinfo_local).page_lsn = DatumGetLSN(slot_getattr(slot, col, &raw mut isnull));
    Assert!(!isnull);

    col += 1;
    remote_typid = DatumGetObjectId(slot_getattr(slot, col, &raw mut isnull));
    Assert!(!isnull);

    col += 1;
    remote_start = DatumGetInt64(slot_getattr(slot, col, &raw mut isnull));
    Assert!(!isnull);

    col += 1;
    remote_increment = DatumGetInt64(slot_getattr(slot, col, &raw mut isnull));
    Assert!(!isnull);

    col += 1;
    remote_min = DatumGetInt64(slot_getattr(slot, col, &raw mut isnull));
    Assert!(!isnull);

    col += 1;
    remote_max = DatumGetInt64(slot_getattr(slot, col, &raw mut isnull));
    Assert!(!isnull);

    col += 1;
    remote_cycle = DatumGetBool(slot_getattr(slot, col, &raw mut isnull));
    Assert!(!isnull);

    /* Sanity check */
    Assert!(col == REMOTE_SEQ_COL_COUNT);

    (*seqinfo_local).found_on_pub = true;

    *sequence_rel = try_table_open((*seqinfo_local).localrelid, RowExclusiveLock as LOCKMODE);

    /* Sequence was concurrently dropped? */
    if (*sequence_rel).is_null() {
        return COPYSEQ_SKIPPED;
    }

    tup = SearchSysCache1(SEQRELID, ObjectIdGetDatum((*seqinfo_local).localrelid));

    /* Sequence was concurrently dropped? */
    if !HeapTupleIsValid(tup) {
        elog!(
            ERROR,
            "cache lookup failed for sequence %u",
            (*seqinfo_local).localrelid
        );
    }

    local_seq = GETSTRUCT(tup) as Form_pg_sequence;

    /* Sequence parameters for remote/local are the same? */
    if (*local_seq).seqtypid != remote_typid
        || (*local_seq).seqstart != remote_start
        || (*local_seq).seqincrement != remote_increment
        || (*local_seq).seqmin != remote_min
        || (*local_seq).seqmax != remote_max
        || (*local_seq).seqcycle != remote_cycle
    {
        result = COPYSEQ_MISMATCH;
    }

    /* Sequence was concurrently renamed? */
    if strcmp(
        (*seqinfo_local).nspname,
        get_namespace_name(RelationGetNamespace(*sequence_rel)),
    ) != 0
        || strcmp(
            (*seqinfo_local).seqname,
            RelationGetRelationName(*sequence_rel),
        ) != 0
    {
        result = COPYSEQ_MISMATCH;
    }

    ReleaseSysCache(tup);
    result
}

/*
 * Apply remote sequence state to local sequence and mark it as
 * synchronized (READY).
 */
unsafe fn copy_sequence(seqinfo: *mut LogicalRepSequenceInfo, seqowner: Oid) -> CopySeqResult {
    let mut ucxt: UserContext = zeroed(); /* uninitialized in the C */
    let aclresult: AclResult;
    let run_as_owner: bool = (*MySubscription).runasowner;
    let seqoid: Oid = (*seqinfo).localrelid;
    let rel: Relation;

    /*
     * Take the subscription object lock before checking whether this sequence
     * is still part of the subscription. The lock is held until the end of
     * the transaction, so the check and the state update below are protected
     * from a concurrent ALTER SUBSCRIPTION ... REFRESH PUBLICATION.
     *
     * AlterSubscription() takes this lock in AccessExclusiveLock mode while
     * removing pg_subscription_rel rows, so the row cannot be removed between
     * the check and the state update.
     */
    LockSharedObject(
        SubscriptionRelationId as Oid,
        (*MySubscription).oid,
        0,
        AccessShareLock as LOCKMODE,
    );

    /*
     * The sequence may no longer be part of the subscription, in which case
     * there is nothing to synchronize and the caller just skips it.
     */
    if !SearchSysCacheExists2(
        SUBSCRIPTIONRELMAP,
        ObjectIdGetDatum(seqoid),
        ObjectIdGetDatum((*MySubscription).oid),
    ) {
        return COPYSEQ_NOT_SUBSCRIBED;
    }

    /*
     * If the user did not opt to run as the owner of the subscription
     * ('run_as_owner'), then copy the sequence as the owner of the sequence.
     */
    if !run_as_owner {
        SwitchToUntrustedUser(seqowner, &raw mut ucxt);
    }

    aclresult = pg_class_aclcheck(seqoid, GetUserId(), ACL_UPDATE as AclMode);

    if aclresult != ACLCHECK_OK {
        if !run_as_owner {
            RestoreUserContext(&raw mut ucxt);
        }

        return COPYSEQ_SUBSCRIBER_INSUFFICIENT_PERM;
    }

    /*
     * The log counter (log_cnt) tracks how many sequence values are still
     * unused locally. It is only relevant to the local node and managed
     * internally by nextval() when allocating new ranges. Since log_cnt does
     * not affect the visible sequence state (like last_value or is_called)
     * and is only used for local caching, it need not be copied to the
     * subscriber during synchronization.
     */
    SetSequence(seqoid, (*seqinfo).last_value, (*seqinfo).is_called);

    if !run_as_owner {
        RestoreUserContext(&raw mut ucxt);
    }

    rel = table_open(
        SubscriptionRelRelationId as Oid,
        RowExclusiveLock as LOCKMODE,
    );

    /*
     * Record the remote sequence's LSN in pg_subscription_rel and mark the
     * sequence as READY. Both locks it needs are held already, the object
     * lock from further up and the relation lock just taken, so say so rather
     * than have it take and release them again.
     */
    UpdateSubscriptionRelState(
        (*MySubscription).oid,
        seqoid,
        SUBREL_STATE_READY as c_char,
        (*seqinfo).page_lsn,
        true,
    );

    table_close(rel, NoLock as LOCKMODE);

    COPYSEQ_SUCCESS
}

/*
 * Copy existing data of sequences from the publisher.
 */
const MAX_SEQUENCES_SYNC_PER_BATCH: c_int = 100;

unsafe fn copy_sequences(conn: *mut WalReceiverConn) {
    pg_func!(copy_sequences);
    let mut cur_batch_base_index: c_int = 0;
    let n_seqinfos: c_int = list_length(seqinfos);
    let mut mismatched_seqs_idx: *mut List = NIL;
    let mut missing_seqs_idx: *mut List = NIL;
    let mut sub_insuffperm_seqs_idx: *mut List = NIL;
    let mut pub_insuffperm_seqs_idx: *mut List = NIL;
    let mut seqstr: StringInfoData = zeroed(); /* uninitialized in the C */
    let mut cmd: StringInfoData = zeroed(); /* uninitialized in the C */
    let mut oldctx: MemoryContext;

    /*
     * Sequence synchronization depends on publisher-side functionality
     * introduced in PostgreSQL 19, so it cannot work against an older
     * publisher.
     */
    if walrcv_server_version(conn) < 190000 {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "cannot synchronize sequences if the publisher is running a version earlier than PostgreSQL 19"
            )
        );
    }

    initStringInfo(&raw mut seqstr);
    initStringInfo(&raw mut cmd);

    /* #define MAX_SEQUENCES_SYNC_PER_BATCH 100: above the function */

    elog!(
        DEBUG1,
        "logical replication sequence synchronization for subscription \"%s\" - total unsynchronized: %d",
        (*MySubscription).name,
        n_seqinfos
    );

    while cur_batch_base_index < n_seqinfos {
        let seqRow: [Oid; REMOTE_SEQ_COL_COUNT as usize] = [
            INT4OID as Oid,
            BOOLOID as Oid,
            INT8OID as Oid,
            BOOLOID as Oid,
            LSNOID as Oid,
            OIDOID as Oid,
            INT8OID as Oid,
            INT8OID as Oid,
            INT8OID as Oid,
            INT8OID as Oid,
            BOOLOID as Oid,
        ];
        let mut batch_size: c_int = 0;
        let mut batch_succeeded_count: c_int = 0;
        let mut batch_mismatched_count: c_int = 0;
        let mut batch_skipped_count: c_int = 0;
        let mut batch_sub_insuffperm_count: c_int = 0;
        let mut batch_pub_insuffperm_count: c_int = 0;
        let batch_missing_count: c_int;

        let res: *mut WalRcvExecResult;
        let slot: *mut TupleTableSlot;

        StartTransactionCommand();
        maybe_reread_subscription();

        let mut idx: c_int = cur_batch_base_index;
        while idx < n_seqinfos {
            let nspname_literal: *mut c_char;
            let seqname_literal: *mut c_char;

            let seqinfo: *mut LogicalRepSequenceInfo =
                list_nth(seqinfos, idx) as *mut LogicalRepSequenceInfo;

            if seqstr.len > 0 {
                appendStringInfoString(&raw mut seqstr, c", ".as_ptr());
            }

            nspname_literal = quote_literal_cstr((*seqinfo).nspname);
            seqname_literal = quote_literal_cstr((*seqinfo).seqname);

            appendStringInfo!(
                &raw mut seqstr,
                "(%s, %s, %d)",
                nspname_literal,
                seqname_literal,
                idx
            );

            batch_size += 1;
            if batch_size == MAX_SEQUENCES_SYNC_PER_BATCH {
                break;
            }
            idx += 1;
        }

        /*
         * We deliberately avoid acquiring a local lock on the sequence before
         * querying the publisher to prevent potential distributed deadlocks
         * in bi-directional replication setups.
         *
         * Example scenario:
         *
         * - On each node, a background worker acquires a lock on a sequence
         * as part of a sync operation.
         *
         * - Concurrently, a user transaction attempts to alter the same
         * sequence, waiting on the background worker's lock.
         *
         * - Meanwhile, a query from the other node tries to access metadata
         * that depends on the completion of the alter operation.
         *
         * - This creates a circular wait across nodes:
         *
         * Node-1: Query -> waits on Alter -> waits on Sync Worker
         *
         * Node-2: Query -> waits on Alter -> waits on Sync Worker
         *
         * Since each node only sees part of the wait graph, the deadlock may
         * go undetected, leading to indefinite blocking.
         *
         * Note: Each entry in VALUES includes an index 'seqidx' that
         * represents the sequence's position in the local 'seqinfos' list.
         * This index is propagated to the query results and later used to
         * directly map the fetched publisher sequence rows back to their
         * corresponding local entries without relying on result order or name
         * matching.
         */
        appendStringInfo!(
            &raw mut cmd,
            "SELECT s.seqidx, has_sequence_privilege(c.oid, 'SELECT'),\n       ps.*, seq.seqtypid,\n       seq.seqstart, seq.seqincrement, seq.seqmin,\n       seq.seqmax, seq.seqcycle\nFROM ( VALUES %s ) AS s (schname, seqname, seqidx)\nJOIN pg_namespace n ON n.nspname = s.schname\nJOIN pg_class c ON c.relnamespace = n.oid AND c.relname = s.seqname\nJOIN pg_sequence seq ON seq.seqrelid = c.oid\nJOIN LATERAL pg_get_sequence_data(seq.seqrelid) AS ps ON true\n",
            seqstr.data
        );

        /* lengthof(seqRow) */
        res = walrcv_exec(conn, cmd.data, seqRow.len() as c_int, seqRow.as_ptr());
        if (*res).status != WALRCV_OK_TUPLES {
            ereport!(
                ERROR,
                errcode(ERRCODE_CONNECTION_FAILURE),
                errmsg!(
                    "could not fetch sequence information from the publisher: %s",
                    (*res).err
                )
            );
        }

        slot = MakeSingleTupleTableSlot((*res).tupledesc, &raw const TTSOpsMinimalTuple);
        while tuplestore_gettupleslot((*res).tuplestore, true, false, slot) {
            let mut sync_status: CopySeqResult;
            let mut seqinfo: *mut LogicalRepSequenceInfo = null_mut();
            let mut sequence_rel: Relation = null_mut();
            let mut seqidx: c_int = 0; /* uninitialized in the C */
            let mut errcallback: ErrorContextCallback = zeroed(); /* uninitialized in the C */

            CHECK_FOR_INTERRUPTS();

            if read_volatile(&raw const ConfigReloadPending) != 0 {
                write_volatile(&raw mut ConfigReloadPending, false as sig_atomic_t);
                ProcessConfigFile(PGC_SIGHUP);
            }

            /*
             * Set up callback to identify the sequence in error messages.
             * seqinfo will be filled once get_and_validate_seq_info()
             * resolves the sequence index.
             */
            errcallback.callback = Some(sequence_sync_error_callback);
            errcallback.arg = (&raw mut seqinfo).cast::<c_void>();
            errcallback.previous = error_context_stack;
            error_context_stack = &raw mut errcallback;

            sync_status = get_and_validate_seq_info(
                slot,
                &raw mut sequence_rel,
                &raw mut seqinfo,
                &raw mut seqidx,
            );
            if sync_status == COPYSEQ_SUCCESS {
                sync_status = copy_sequence(seqinfo, (*(*sequence_rel).rd_rel).relowner);
            }

            /* Pop the error context stack */
            error_context_stack = errcallback.previous;

            match sync_status {
                COPYSEQ_SUCCESS => {
                    elog!(
                        DEBUG1,
                        "logical replication synchronization for subscription \"%s\", sequence \"%s.%s\" has finished",
                        (*MySubscription).name,
                        (*seqinfo).nspname,
                        (*seqinfo).seqname
                    );
                    batch_succeeded_count += 1;
                }
                COPYSEQ_MISMATCH => {
                    /*
                     * Remember mismatched sequences in a long-lived memory
                     * context since these will be used after the transaction
                     * is committed.
                     */
                    oldctx = MemoryContextSwitchTo(ApplyContext);
                    mismatched_seqs_idx = lappend_int(mismatched_seqs_idx, seqidx);
                    MemoryContextSwitchTo(oldctx);
                    batch_mismatched_count += 1;
                }
                COPYSEQ_SUBSCRIBER_INSUFFICIENT_PERM => {
                    /*
                     * Remember sequences with insufficient privileges in a
                     * long-lived memory context since these will be used
                     * after the transaction is committed.
                     */
                    oldctx = MemoryContextSwitchTo(ApplyContext);
                    sub_insuffperm_seqs_idx = lappend_int(sub_insuffperm_seqs_idx, seqidx);
                    MemoryContextSwitchTo(oldctx);
                    batch_sub_insuffperm_count += 1;
                }
                COPYSEQ_PUBLISHER_INSUFFICIENT_PERM => {
                    /*
                     * Remember sequences for which the publisher lacks the
                     * privileges required by pg_get_sequence_data().
                     */
                    oldctx = MemoryContextSwitchTo(ApplyContext);
                    pub_insuffperm_seqs_idx = lappend_int(pub_insuffperm_seqs_idx, seqidx);
                    MemoryContextSwitchTo(oldctx);
                    batch_pub_insuffperm_count += 1;
                }
                COPYSEQ_SKIPPED => {
                    /*
                     * Concurrent removal of a sequence on the subscriber is
                     * treated as success, since the only viable action is to
                     * skip the corresponding sequence data. Missing sequences
                     * on the publisher are treated as ERROR.
                     */
                    if (*seqinfo).found_on_pub {
                        ereport!(
                            LOG,
                            errmsg!(
                                "skip synchronization of sequence \"%s.%s\" because it has been dropped concurrently",
                                (*seqinfo).nspname,
                                (*seqinfo).seqname
                            )
                        );
                        batch_skipped_count += 1;
                    }
                }
                COPYSEQ_NOT_SUBSCRIBED => {
                    /*
                     * A concurrent refresh removed this sequence from the
                     * subscription. Skipping it is the only sensible action,
                     * and it must not be treated as an error.
                     */
                    ereport!(
                        LOG,
                        errmsg!(
                            "skip synchronization of sequence \"%s.%s\" because it is no longer part of subscription \"%s\"",
                            (*seqinfo).nspname,
                            (*seqinfo).seqname,
                            (*MySubscription).name
                        )
                    );
                    batch_skipped_count += 1;
                }
                /* the C's switch has no default: no other value reaches it */
                _ => {}
            }

            if !sequence_rel.is_null() {
                table_close(sequence_rel, NoLock as LOCKMODE);
            }
        }

        ExecDropSingleTupleTableSlot(slot);
        walrcv_clear_result(res);
        resetStringInfo(&raw mut seqstr);
        resetStringInfo(&raw mut cmd);

        /*
         * (counts of result rows: they can exceed batch_size only if the
         * publisher returns rows the query cannot give; computed wrapping, as
         * the C does)
         */
        batch_missing_count = batch_size.wrapping_sub(
            batch_succeeded_count
                .wrapping_add(batch_mismatched_count)
                .wrapping_add(batch_sub_insuffperm_count)
                .wrapping_add(batch_pub_insuffperm_count)
                .wrapping_add(batch_skipped_count),
        );

        elog!(
            DEBUG1,
            "logical replication sequence synchronization for subscription \"%s\" - batch #%d = %d attempted, %d succeeded, %d mismatched, %d subscriber insufficient permission, %d publisher insufficient permission, %d missing from publisher, %d skipped",
            (*MySubscription).name,
            (cur_batch_base_index / MAX_SEQUENCES_SYNC_PER_BATCH) + 1,
            batch_size,
            batch_succeeded_count,
            batch_mismatched_count,
            batch_sub_insuffperm_count,
            batch_pub_insuffperm_count,
            batch_missing_count,
            batch_skipped_count
        );

        /* Commit this batch, and prepare for next batch */
        CommitTransactionCommand();

        if batch_missing_count != 0 {
            let mut idx: c_int = cur_batch_base_index;
            while idx < cur_batch_base_index + batch_size {
                let seqinfo: *mut LogicalRepSequenceInfo =
                    list_nth(seqinfos, idx) as *mut LogicalRepSequenceInfo;

                /* If the sequence was not found on publisher, record it */
                if !(*seqinfo).found_on_pub {
                    missing_seqs_idx = lappend_int(missing_seqs_idx, idx);
                }
                idx += 1;
            }
        }

        /*
         * cur_batch_base_index is not incremented sequentially because some
         * sequences may be missing, and the number of fetched rows may not
         * match the batch size.
         */
        cur_batch_base_index += batch_size;
    }

    /* Report mismatches, permission issues, or missing sequences */
    report_sequence_errors(
        mismatched_seqs_idx,
        sub_insuffperm_seqs_idx,
        pub_insuffperm_seqs_idx,
        missing_seqs_idx,
    );
}

/*
 * Identifies sequences that require synchronization and initiates the
 * synchronization process.
 */
unsafe fn LogicalRepSyncSequences() {
    pg_func!(LogicalRepSyncSequences);
    let mut err: *mut c_char = null_mut(); /* uninitialized in the C */
    let must_use_password: bool;
    let rel: Relation;
    let mut tup: HeapTuple;
    let mut skey: [ScanKeyData; 2] = zeroed(); /* uninitialized in the C */
    let scan: SysScanDesc;
    let subid: Oid = (*MyLogicalRepWorker).subid;
    let mut app_name: StringInfoData = zeroed(); /* uninitialized in the C */

    StartTransactionCommand();
    maybe_reread_subscription();

    rel = table_open(
        SubscriptionRelRelationId as Oid,
        AccessShareLock as LOCKMODE,
    );

    ScanKeyInit(
        skey.as_mut_ptr(),
        Anum_pg_subscription_rel_srsubid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(subid),
    );

    ScanKeyInit(
        skey.as_mut_ptr().offset(1),
        Anum_pg_subscription_rel_srsubstate as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_CHAREQ as RegProcedure,
        CharGetDatum(SUBREL_STATE_INIT as c_char),
    );

    scan = systable_beginscan(rel, InvalidOid, false, null_mut(), 2, skey.as_mut_ptr());
    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }

        let subrel: Form_pg_subscription_rel;
        let seq: *mut LogicalRepSequenceInfo;
        let sequence_rel: Relation;
        let oldctx: MemoryContext;

        CHECK_FOR_INTERRUPTS();

        subrel = GETSTRUCT(tup) as Form_pg_subscription_rel;

        /*
         * Lock the sequence so its identity (namespace and name) cannot
         * change under us via a concurrent DROP, RENAME or SET SCHEMA. The
         * lock is released immediately rather than at the transaction end.
         * The later synchronization does not depend on this captured identity
         * remaining valid, as it re-opens the sequence and tolerates
         * concurrent changes. Releasing early also avoids holding one lock
         * per sequence, which could exhaust the lock table.
         */
        sequence_rel = try_table_open((*subrel).srrelid, AccessShareLock as LOCKMODE);

        /* Skip if sequence was dropped concurrently */
        if sequence_rel.is_null() {
            continue;
        }

        /* Skip if the relation is not a sequence */
        if (*(*sequence_rel).rd_rel).relkind != RELKIND_SEQUENCE as c_char {
            table_close(sequence_rel, AccessShareLock as LOCKMODE);
            continue;
        }

        /*
         * Worker needs to process sequences across transaction boundary, so
         * allocate them under long-lived context.
         */
        oldctx = MemoryContextSwitchTo(ApplyContext);

        seq = palloc0_object::<LogicalRepSequenceInfo>();
        (*seq).localrelid = (*subrel).srrelid;
        (*seq).nspname = get_namespace_name(RelationGetNamespace(sequence_rel));
        (*seq).seqname = pstrdup(RelationGetRelationName(sequence_rel));
        seqinfos = lappend(seqinfos, seq as *mut c_void);

        MemoryContextSwitchTo(oldctx);

        table_close(sequence_rel, AccessShareLock as LOCKMODE);
    }

    /* Cleanup */
    systable_endscan(scan);
    table_close(rel, AccessShareLock as LOCKMODE);

    CommitTransactionCommand();

    /*
     * Exit early if no catalog entries found, likely due to concurrent drops.
     */
    if seqinfos.is_null() {
        return;
    }

    /* Is the use of a password mandatory? */
    must_use_password = (*MySubscription).passwordrequired && !(*MySubscription).ownersuperuser;

    initStringInfo(&raw mut app_name);
    /* "pg_%u_sequence_sync_" UINT64_FORMAT; UINT64_FORMAT is "%" PRIu64 */
    appendStringInfo!(
        &raw mut app_name,
        "pg_%u_sequence_sync_%llu",
        (*MySubscription).oid,
        GetSystemIdentifier()
    );

    /*
     * Establish the connection to the publisher for sequence synchronization.
     */
    LogRepWorkerWalRcvConn = walrcv_connect(
        MySubscriptionConninfo,
        true,
        true,
        must_use_password,
        app_name.data,
        &raw mut err,
    );
    if LogRepWorkerWalRcvConn.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONNECTION_FAILURE),
            errmsg!(
                "sequencesync worker for subscription \"%s\" could not connect to the publisher: %s",
                (*MySubscription).name,
                err
            )
        );
    }

    pfree(app_name.data as *mut c_void);

    copy_sequences(LogRepWorkerWalRcvConn);
}

/*
 * Execute the initial sync with error handling. Disable the subscription,
 * if required.
 *
 * Note that we don't handle FATAL errors which are probably because of system
 * resource error and are not repeatable.
 */
unsafe fn start_sequence_sync() {
    pg_func!(start_sequence_sync);
    Assert!(am_sequencesync_worker());

    /* The body writes no local. */
    let mut pg_try = PG_TRY(|| {
        /* Call initial sync. */
        LogicalRepSyncSequences();
    });
    if PG_CATCH(&mut pg_try) {
        if (*MySubscription).disableonerr {
            DisableSubscriptionAndExit();
        } else {
            /*
             * Report the worker failed during sequence synchronization. Abort
             * the current transaction so that the stats message is sent in an
             * idle state.
             */
            AbortOutOfAnyTransaction();
            pgstat_report_subscription_error((*MySubscription).oid);

            PG_RE_THROW();
        }
    }
    PG_END_TRY(pg_try);
}

/* Logical Replication sequencesync worker entry point */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SequenceSyncWorkerMain(main_arg: Datum) {
    let worker_slot: c_int = DatumGetInt32(main_arg);

    /*
     * Ignore default_transaction_read_only for sequence synchronization
     * workers, as they need to be able to modify sequences regardless of that
     * setting.
     */
    SetConfigOption(
        c"default_transaction_read_only".as_ptr(),
        c"off".as_ptr(),
        PGC_SUSET,
        PGC_S_OVERRIDE,
    );

    SetupApplyOrSyncWorker(worker_slot);

    start_sequence_sync();

    FinishSyncWorker();
}
