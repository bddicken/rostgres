/*-------------------------------------------------------------------------
 * applyparallelworker.rs
 *	   Support routines for applying xact by parallel apply worker
 *
 * Copyright (c) 2023-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/replication/logical/applyparallelworker.rs
 *
 * Ported from applyparallelworker.c.
 *
 * This file contains the code to launch, set up, and teardown a parallel apply
 * worker which receives the changes from the leader worker and invokes routines
 * to apply those on the subscriber database. Additionally, this file contains
 * routines that are intended to support setting up, using, and tearing down a
 * ParallelApplyWorkerInfo which is required so the leader worker and parallel
 * apply workers can communicate with each other.
 *
 * The parallel apply workers are assigned (if available) as soon as xact's
 * first stream is received for subscriptions that have set their 'streaming'
 * option as parallel. The leader apply worker will send changes to this new
 * worker via shared memory. We keep this worker assigned till the transaction
 * commit is received and also wait for the worker to finish at commit. This
 * preserves commit ordering and avoid file I/O in most cases, although we
 * still need to spill to a file if there is no worker available. See comments
 * atop logical/worker to know more about streamed xacts whose changes are
 * spilled to disk. It is important to maintain commit order to avoid failures
 * due to: (a) transaction dependencies - say if we insert a row in the first
 * transaction and update it in the second transaction on publisher then
 * allowing the subscriber to apply both in parallel can lead to failure in the
 * update; (b) deadlocks - allowing transactions that update the same set of
 * rows/tables in the opposite order to be applied in parallel can lead to
 * deadlocks.
 *
 * A worker pool is used to avoid restarting workers for each streaming
 * transaction. We maintain each worker's information (ParallelApplyWorkerInfo)
 * in the ParallelApplyWorkerPool. After successfully launching a new worker,
 * its information is added to the ParallelApplyWorkerPool. Once the worker
 * finishes applying the transaction, it is marked as available for re-use.
 * Now, before starting a new worker to apply the streaming transaction, we
 * check the list for any available worker. Note that we retain a maximum of
 * half the max_parallel_apply_workers_per_subscription workers in the pool and
 * after that, we simply exit the worker after applying the transaction.
 *
 * XXX This worker pool threshold is arbitrary and we can provide a GUC
 * variable for this in the future if required.
 *
 * The leader apply worker will create a separate dynamic shared memory segment
 * when each parallel apply worker starts. The reason for this design is that
 * we cannot predict how many workers will be needed. It may be possible to
 * allocate enough shared memory in one segment based on the maximum number of
 * parallel apply workers (max_parallel_apply_workers_per_subscription), but
 * this would waste memory if no process is actually started.
 *
 * The dynamic shared memory segment contains: (a) a shm_mq that is used to
 * send changes in the transaction from leader apply worker to parallel apply
 * worker; (b) another shm_mq that is used to send errors (and other messages
 * reported via elog/ereport) from the parallel apply worker to leader apply
 * worker; (c) necessary information to be shared among parallel apply workers
 * and the leader apply worker (i.e. members of ParallelApplyWorkerShared).
 *
 * Locking Considerations
 * ----------------------
 * We have a risk of deadlock due to concurrently applying the transactions in
 * parallel mode that were independent on the publisher side but became
 * dependent on the subscriber side due to the different database structures
 * (like schema of subscription tables, constraints, etc.) on each side. This
 * can happen even without parallel mode when there are concurrent operations
 * on the subscriber. In order to detect the deadlocks among leader (LA) and
 * parallel apply (PA) workers, we used lmgr locks when the PA waits for the
 * next stream (set of changes) and LA waits for PA to finish the transaction.
 * An alternative approach could be to not allow parallelism when the schema of
 * tables is different between the publisher and subscriber but that would be
 * too restrictive and would require the publisher to send much more
 * information than it is currently sending.
 *
 * Consider a case where the subscribed table does not have a unique key on the
 * publisher and has a unique key on the subscriber. The deadlock can happen in
 * the following ways:
 *
 * 1) Deadlock between the leader apply worker and a parallel apply worker
 *
 * Consider that the parallel apply worker (PA) is executing TX-1 and the
 * leader apply worker (LA) is executing TX-2 concurrently on the subscriber.
 * Now, LA is waiting for PA because of the unique key constraint of the
 * subscribed table while PA is waiting for LA to send the next stream of
 * changes or transaction finish command message.
 *
 * In order for lmgr to detect this, we have LA acquire a session lock on the
 * remote transaction (by pa_lock_stream()) and have PA wait on the lock before
 * trying to receive the next stream of changes. Specifically, LA will acquire
 * the lock in AccessExclusive mode before sending the STREAM_STOP and will
 * release it if already acquired after sending the STREAM_START, STREAM_ABORT
 * (for toplevel transaction), STREAM_PREPARE, and STREAM_COMMIT. The PA will
 * acquire the lock in AccessShare mode after processing STREAM_STOP and
 * STREAM_ABORT (for subtransaction) and then release the lock immediately
 * after acquiring it.
 *
 * The lock graph for the above example will look as follows:
 * LA (waiting to acquire the lock on the unique index) -> PA (waiting to
 * acquire the stream lock) -> LA
 *
 * This way, when PA is waiting for LA for the next stream of changes, we can
 * have a wait-edge from PA to LA in lmgr, which will make us detect the
 * deadlock between LA and PA.
 *
 * 2) Deadlock between the leader apply worker and parallel apply workers
 *
 * This scenario is similar to the first case but TX-1 and TX-2 are executed by
 * two parallel apply workers (PA-1 and PA-2 respectively). In this scenario,
 * PA-2 is waiting for PA-1 to complete its transaction while PA-1 is waiting
 * for subsequent input from LA. Also, LA is waiting for PA-2 to complete its
 * transaction in order to preserve the commit order. There is a deadlock among
 * the three processes.
 *
 * In order for lmgr to detect this, we have PA acquire a session lock (this is
 * a different lock than referred in the previous case, see
 * pa_lock_transaction()) on the transaction being applied and have LA wait on
 * the lock before proceeding in the transaction finish commands. Specifically,
 * PA will acquire this lock in AccessExclusive mode before executing the first
 * message of the transaction and release it at the xact end. LA will acquire
 * this lock in AccessShare mode at transaction finish commands and release it
 * immediately.
 *
 * The lock graph for the above example will look as follows:
 * LA (waiting to acquire the transaction lock) -> PA-2 (waiting to acquire the
 * lock due to unique index constraint) -> PA-1 (waiting to acquire the stream
 * lock) -> LA
 *
 * This way when LA is waiting to finish the transaction end command to preserve
 * the commit order, we will be able to detect deadlock, if any.
 *
 * One might think we can use XactLockTableWait(), but XactLockTableWait()
 * considers PREPARED TRANSACTION as still in progress which means the lock
 * won't be released even after the parallel apply worker has prepared the
 * transaction.
 *
 * 3) Deadlock when the shm_mq buffer is full
 *
 * In the previous scenario (ie. PA-1 and PA-2 are executing transactions
 * concurrently), if the shm_mq buffer between LA and PA-2 is full, LA has to
 * wait to send messages, and this wait doesn't appear in lmgr.
 *
 * To avoid this wait, we use a non-blocking write and wait with a timeout. If
 * the timeout is exceeded, the LA will serialize all the pending messages to
 * a file and indicate PA-2 that it needs to read that file for the remaining
 * messages. Then LA will start waiting for commit as in the previous case
 * which will detect deadlock if any. See pa_send_data() and
 * enum TransApplyAction.
 *
 * Lock types
 * ----------
 * Both the stream lock and the transaction lock mentioned above are
 * session-level locks because both locks could be acquired outside the
 * transaction, and the stream lock in the leader needs to persist across
 * transaction boundaries i.e. until the end of the streaming transaction.
 *
 * (Port notes.  The C's forward declarations of its static functions have
 * no counterpart.  pa_shutdown is passed to before_shmem_exit(), so it is a
 * private `unsafe extern "C" fn`; nothing compares its address.
 * ParallelApplyWorkerEntry is a private struct of the C, defined here with
 * `#[repr(C)]` and its layout asserted with the numbers of a C program
 * compiled against the 19.0 headers.  ParallelApplyMessagePending is
 * `volatile sig_atomic_t` in the C, set by
 * HandleParallelApplyMessageInterrupt from a signal handler: every access
 * here is a write_volatile.  InterruptPending (globals.c) likewise.)
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, align_of, offset_of, size_of};
use core::ptr::{null_mut, read_volatile, write_volatile};

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(pa_allocate_worker(_));
pg_check_decl!(pa_find_worker(_));
pg_check_decl!(pa_detach_all_error_mq());
pg_check_decl!(ParallelApplyWorkerMain(_));
pg_check_decl!(HandleParallelApplyMessageInterrupt());
pg_check_decl!(ProcessParallelApplyMessages());
pg_check_decl!(pa_send_data(_, _, _));
pg_check_decl!(pa_switch_to_partial_serialize(_, _));
pg_check_decl!(pa_set_xact_state(_, _));
pg_check_decl!(pa_set_stream_apply_worker(_));
pg_check_decl!(pa_start_subtrans(_, _));
pg_check_decl!(pa_reset_subtrans());
pg_check_decl!(pa_stream_abort(_));
pg_check_decl!(pa_set_fileset_state(_, _));
pg_check_decl!(pa_lock_stream(_, _));
pg_check_decl!(pa_unlock_stream(_, _));
pg_check_decl!(pa_lock_transaction(_, _));
pg_check_decl!(pa_unlock_transaction(_, _));
pg_check_decl!(pa_decr_and_wait_stream_block());
pg_check_decl!(pa_xact_finish(_, _));

/* #define PG_LOGICAL_APPLY_SHM_MAGIC 0x787ca067 */
const PG_LOGICAL_APPLY_SHM_MAGIC: c_int = 0x787ca067;

/*
 * DSM keys for parallel apply worker. Unlike other parallel execution code,
 * since we don't need to worry about DSM keys conflicting with plan_node_id we
 * can use small integers.
 */
const PARALLEL_APPLY_KEY_SHARED: c_int = 1;
const PARALLEL_APPLY_KEY_MQ: c_int = 2;
const PARALLEL_APPLY_KEY_ERROR_QUEUE: c_int = 3;

/* Queue size of DSM, 16 MB for now. */
/* #define DSM_QUEUE_SIZE	(16 * 1024 * 1024) */
const DSM_QUEUE_SIZE: c_int = 16 * 1024 * 1024;

/*
 * Error queue size of DSM. It is desirable to make it large enough that a
 * typical ErrorResponse can be sent without blocking. That way, a worker that
 * errors out can write the whole message into the queue and terminate without
 * waiting for the user backend.
 */
/* #define DSM_ERROR_QUEUE_SIZE			(16 * 1024) */
const DSM_ERROR_QUEUE_SIZE: c_int = 16 * 1024;

/*
 * There are three fields in each message received by the parallel apply
 * worker: start_lsn, end_lsn and send_time. Because we have updated these
 * statistics in the leader apply worker, we can ignore these fields in the
 * parallel apply worker (see function LogicalRepApplyLoop).
 */
/* #define SIZE_STATS_MESSAGE (2 * sizeof(XLogRecPtr) + sizeof(TimestampTz)) */
const SIZE_STATS_MESSAGE: Size = 2 * size_of::<XLogRecPtr>() + size_of::<TimestampTz>();

/*
 * The type of session-level lock on a transaction being applied on a logical
 * replication subscriber.
 */
const PARALLEL_APPLY_LOCK_STREAM: c_int = 0;
const PARALLEL_APPLY_LOCK_XACT: c_int = 1;

/*
 * Hash table entry to map xid to the parallel apply worker state.
 */
#[repr(C)]
struct ParallelApplyWorkerEntry {
    xid: TransactionId, /* Hash key -- must be first */
    winfo: *mut ParallelApplyWorkerInfo,
}

/* the numbers of a C program compiled against the oracle's headers */
const _: () = assert!(
    size_of::<ParallelApplyWorkerEntry>() == 16
        && align_of::<ParallelApplyWorkerEntry>() == 8
        && offset_of!(ParallelApplyWorkerEntry, xid) == 0
        && offset_of!(ParallelApplyWorkerEntry, winfo) == 8
);

/*
 * A hash table used to cache the state of streaming transactions being applied
 * by the parallel apply workers.
 */
static mut ParallelApplyTxnHash: *mut HTAB = null_mut();

/*
 * A list (pool) of active parallel apply workers. The information for
 * the new worker is added to the list after successfully launching it. The
 * list entry is removed if there are already enough workers in the worker
 * pool at the end of the transaction. For more information about the worker
 * pool, see comments atop this file.
 */
static mut ParallelApplyWorkerPool: *mut List = NIL;

/*
 * Information shared between leader apply worker and parallel apply worker.
 */
#[unsafe(no_mangle)]
pub static mut MyParallelShared: *mut ParallelApplyWorkerShared = null_mut();

/*
 * Is there a message sent by a parallel apply worker that the leader apply
 * worker needs to receive?
 */
/* volatile sig_atomic_t in the C: every access is a write_volatile */
#[unsafe(no_mangle)]
pub static mut ParallelApplyMessagePending: sig_atomic_t = false as sig_atomic_t;

/* the exported variables have the types the headers declare */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut *mut ParallelApplyWorkerShared; 2] =
            [&raw mut pg_sys::MyParallelShared, &raw mut MyParallelShared];
        let _: [*mut sig_atomic_t; 2] = [
            &raw mut pg_sys::ParallelApplyMessagePending,
            &raw mut ParallelApplyMessagePending,
        ];
    }
};

/*
 * Cache the parallel apply worker information required for applying the
 * current streaming transaction. It is used to save the cost of searching the
 * hash table when applying the changes between STREAM_START and STREAM_STOP.
 */
static mut stream_apply_worker: *mut ParallelApplyWorkerInfo = null_mut();

/* A list to maintain subtransactions, if any. */
static mut subxactlist: *mut List = NIL;

/*
 * Returns true if it is OK to start a parallel apply worker, false otherwise.
 */
unsafe fn pa_can_start() -> bool {
    /* Only leader apply workers can start parallel apply workers. */
    if !am_leader_apply_worker() {
        return false;
    }

    /*
     * It is good to check for any change in the subscription parameter to
     * avoid the case where for a very long time the change doesn't get
     * reflected. This can happen when there is a constant flow of streaming
     * transactions that are handled by parallel apply workers.
     *
     * It is better to do it before the below checks so that the latest values
     * of subscription can be used for the checks.
     */
    maybe_reread_subscription();

    /*
     * Don't start a new parallel apply worker if the subscription is not
     * using parallel streaming mode, or if the publisher does not support
     * parallel apply.
     */
    if !(*MyLogicalRepWorker).parallel_apply {
        return false;
    }

    /*
     * Don't start a new parallel worker if user has set skiplsn as it's
     * possible that they want to skip the streaming transaction. For
     * streaming transactions, we need to serialize the transaction to a file
     * so that we can get the last LSN of the transaction to judge whether to
     * skip before starting to apply the change.
     *
     * One might think that we could allow parallelism if the first lsn of the
     * transaction is greater than skiplsn, but we don't send it with the
     * STREAM START message, and it doesn't seem worth sending the extra eight
     * bytes with the STREAM START to enable parallelism for this case.
     */
    if XLogRecPtrIsValid((*MySubscription).skiplsn) {
        return false;
    }

    /*
     * For streaming transactions that are being applied using a parallel
     * apply worker, we cannot decide whether to apply the change for a
     * relation that is not in the READY state (see
     * should_apply_changes_for_rel) as we won't know remote_final_lsn by that
     * time. So, we don't start the new parallel apply worker in this case.
     */
    if !AllTablesyncsReady() {
        return false;
    }

    true
}

/*
 * Set up a dynamic shared memory segment.
 *
 * We set up a control region that contains a fixed-size worker info
 * (ParallelApplyWorkerShared), a message queue, and an error queue.
 *
 * Returns true on success, false on failure.
 */
unsafe fn pa_setup_dsm(winfo: *mut ParallelApplyWorkerInfo) -> bool {
    /* uninitialized in the C; shm_toc_initialize_estimator sets both fields */
    let mut e: shm_toc_estimator = MaybeUninit::zeroed().assume_init();
    let segsize: Size;
    let seg: *mut dsm_segment;
    let toc: *mut shm_toc;
    let shared: *mut ParallelApplyWorkerShared;
    let mut mq: *mut shm_mq;
    let queue_size: Size = DSM_QUEUE_SIZE as Size;
    let error_queue_size: Size = DSM_ERROR_QUEUE_SIZE as Size;

    /*
     * Estimate how much shared memory we need.
     *
     * Because the TOC machinery may choose to insert padding of oddly-sized
     * requests, we must estimate each chunk separately.
     *
     * We need one key to register the location of the header, and two other
     * keys to track the locations of the message queue and the error message
     * queue.
     */
    shm_toc_initialize_estimator(&raw mut e);
    shm_toc_estimate_chunk(&raw mut e, size_of::<ParallelApplyWorkerShared>());
    shm_toc_estimate_chunk(&raw mut e, queue_size);
    shm_toc_estimate_chunk(&raw mut e, error_queue_size);

    shm_toc_estimate_keys(&raw mut e, 3);
    segsize = shm_toc_estimate(&raw mut e);

    /* Create the shared memory segment and establish a table of contents. */
    seg = dsm_create(shm_toc_estimate(&raw mut e), 0);
    if seg.is_null() {
        return false;
    }

    toc = shm_toc_create(
        PG_LOGICAL_APPLY_SHM_MAGIC as uint64,
        dsm_segment_address(seg),
        segsize,
    );

    /* Set up the header region. */
    shared = shm_toc_allocate(toc, size_of::<ParallelApplyWorkerShared>())
        as *mut ParallelApplyWorkerShared;
    SpinLockInit(&raw mut (*shared).mutex);

    (*shared).xact_state = PARALLEL_TRANS_UNKNOWN;
    pg_atomic_init_u32(&raw mut (*shared).pending_stream_count, 0);
    (*shared).last_commit_end = InvalidXLogRecPtr as XLogRecPtr;
    (*shared).fileset_state = FS_EMPTY;

    shm_toc_insert(toc, PARALLEL_APPLY_KEY_SHARED as uint64, shared.cast());

    /* Set up message queue for the worker. */
    mq = shm_mq_create(shm_toc_allocate(toc, queue_size), queue_size);
    shm_toc_insert(toc, PARALLEL_APPLY_KEY_MQ as uint64, mq.cast());
    shm_mq_set_sender(mq, MyProc);

    /* Attach the queue. */
    (*winfo).mq_handle = shm_mq_attach(mq, seg, null_mut());

    /* Set up error queue for the worker. */
    mq = shm_mq_create(shm_toc_allocate(toc, error_queue_size), error_queue_size);
    shm_toc_insert(toc, PARALLEL_APPLY_KEY_ERROR_QUEUE as uint64, mq.cast());
    shm_mq_set_receiver(mq, MyProc);

    /* Attach the queue. */
    (*winfo).error_mq_handle = shm_mq_attach(mq, seg, null_mut());

    /* Return results to caller. */
    (*winfo).dsm_seg = seg;
    (*winfo).shared = shared;

    true
}

/*
 * Try to get a parallel apply worker from the pool. If none is available then
 * start a new one.
 */
unsafe fn pa_launch_parallel_worker() -> *mut ParallelApplyWorkerInfo {
    let oldcontext: MemoryContext;
    let launched: bool;
    let mut winfo: *mut ParallelApplyWorkerInfo;
    let mut lc: *mut ListCell;

    /* Try to get an available parallel apply worker from the worker pool. */
    foreach!(lc, ParallelApplyWorkerPool, {
        winfo = (*lfirst(lc)).cast::<ParallelApplyWorkerInfo>();

        if !(*winfo).in_use {
            return winfo;
        }
    });

    /*
     * Start a new parallel apply worker.
     *
     * The worker info can be used for the lifetime of the worker process, so
     * create it in a permanent context.
     */
    oldcontext = MemoryContextSwitchTo(ApplyContext);

    winfo = palloc0_object::<ParallelApplyWorkerInfo>();

    /* Setup shared memory. */
    if !pa_setup_dsm(winfo) {
        MemoryContextSwitchTo(oldcontext);
        pfree(winfo.cast());
        return null_mut();
    }

    launched = logicalrep_worker_launch(
        WORKERTYPE_PARALLEL_APPLY,
        (*MyLogicalRepWorker).dbid,
        (*MySubscription).oid,
        (*MySubscription).name,
        (*MyLogicalRepWorker).userid,
        InvalidOid,
        dsm_segment_handle((*winfo).dsm_seg),
        false,
    );

    if launched {
        ParallelApplyWorkerPool = lappend(ParallelApplyWorkerPool, winfo.cast());
    } else {
        pa_free_worker_info(winfo);
        winfo = null_mut();
    }

    MemoryContextSwitchTo(oldcontext);

    winfo
}

/*
 * Allocate a parallel apply worker that will be used for the specified xid.
 *
 * We first try to get an available worker from the pool, if any and then try
 * to launch a new worker. On successful allocation, remember the worker
 * information in the hash table so that we can get it later for processing the
 * streaming changes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pa_allocate_worker(xid: TransactionId) {
    pg_func!(pa_allocate_worker);

    /* uninitialized in the C; set by hash_search */
    let mut found: bool = false;
    #[allow(unused_assignments)] /* the C's initializer, overwritten before use */
    let mut winfo: *mut ParallelApplyWorkerInfo = null_mut();
    let entry: *mut ParallelApplyWorkerEntry;

    if !pa_can_start() {
        return;
    }

    winfo = pa_launch_parallel_worker();
    if winfo.is_null() {
        return;
    }

    /* First time through, initialize parallel apply worker state hashtable. */
    if ParallelApplyTxnHash.is_null() {
        /* uninitialized in the C; MemSet to zero below */
        let mut ctl: HASHCTL = MaybeUninit::zeroed().assume_init();

        MemSet(&raw mut ctl, 0, size_of::<HASHCTL>());
        ctl.keysize = size_of::<TransactionId>();
        ctl.entrysize = size_of::<ParallelApplyWorkerEntry>();
        ctl.hcxt = ApplyContext;

        ParallelApplyTxnHash = hash_create(
            c"logical replication parallel apply workers hash".as_ptr(),
            16,
            &raw const ctl,
            HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
        );
    }

    /* Create an entry for the requested transaction. */
    entry = hash_search(
        ParallelApplyTxnHash,
        (&raw const xid).cast(),
        HASH_ENTER,
        &raw mut found,
    ) as *mut ParallelApplyWorkerEntry;
    if found {
        elog!(ERROR, "hash table corrupted");
    }

    /* Update the transaction information in shared memory. */
    SpinLockAcquire(&raw mut (*(*winfo).shared).mutex);
    (*(*winfo).shared).xact_state = PARALLEL_TRANS_UNKNOWN;
    (*(*winfo).shared).xid = xid;
    SpinLockRelease(&raw mut (*(*winfo).shared).mutex);

    (*winfo).in_use = true;
    (*winfo).serialize_changes = false;
    (*entry).winfo = winfo;
}

/*
 * Find the assigned worker for the given transaction, if any.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pa_find_worker(xid: TransactionId) -> *mut ParallelApplyWorkerInfo {
    /* uninitialized in the C; set by hash_search */
    let mut found: bool = false;
    let entry: *mut ParallelApplyWorkerEntry;

    if !TransactionIdIsValid(xid) {
        return null_mut();
    }

    if ParallelApplyTxnHash.is_null() {
        return null_mut();
    }

    /* Return the cached parallel apply worker if valid. */
    if !stream_apply_worker.is_null() {
        return stream_apply_worker;
    }

    /* Find an entry for the requested transaction. */
    entry = hash_search(
        ParallelApplyTxnHash,
        (&raw const xid).cast(),
        HASH_FIND,
        &raw mut found,
    ) as *mut ParallelApplyWorkerEntry;
    if found {
        /* The worker must not have exited.  */
        Assert!((*(*entry).winfo).in_use);
        return (*entry).winfo;
    }

    null_mut()
}

/*
 * Makes the worker available for reuse.
 *
 * This removes the parallel apply worker entry from the hash table so that it
 * can't be used. If there are enough workers in the pool, it stops the worker
 * and frees the corresponding info. Otherwise it just marks the worker as
 * available for reuse.
 *
 * For more information about the worker pool, see comments atop this file.
 */
unsafe fn pa_free_worker(winfo: *mut ParallelApplyWorkerInfo) {
    pg_func!(pa_free_worker);

    Assert!(!am_parallel_apply_worker());
    Assert!((*winfo).in_use);
    Assert!(pa_get_xact_state((*winfo).shared) == PARALLEL_TRANS_FINISHED);

    if hash_search(
        ParallelApplyTxnHash,
        (&raw const (*(*winfo).shared).xid).cast(),
        HASH_REMOVE,
        null_mut(),
    )
    .is_null()
    {
        elog!(ERROR, "hash table corrupted");
    }

    /*
     * Stop the worker if there are enough workers in the pool.
     *
     * XXX Additionally, we also stop the worker if the leader apply worker
     * serialize part of the transaction data due to a send timeout. This is
     * because the message could be partially written to the queue and there
     * is no way to clean the queue other than resending the message until it
     * succeeds. Instead of trying to send the data which anyway would have
     * been serialized and then letting the parallel apply worker deal with
     * the spurious message, we stop the worker.
     */
    if (*winfo).serialize_changes
        || list_length(ParallelApplyWorkerPool) > (max_parallel_apply_workers_per_subscription / 2)
    {
        logicalrep_pa_worker_stop(winfo);
        pa_free_worker_info(winfo);

        return;
    }

    (*winfo).in_use = false;
    (*winfo).serialize_changes = false;
}

/*
 * Free the parallel apply worker information and unlink the files with
 * serialized changes if any.
 */
unsafe fn pa_free_worker_info(winfo: *mut ParallelApplyWorkerInfo) {
    Assert!(!winfo.is_null());

    if !(*winfo).mq_handle.is_null() {
        shm_mq_detach((*winfo).mq_handle);
    }

    if !(*winfo).error_mq_handle.is_null() {
        shm_mq_detach((*winfo).error_mq_handle);
    }

    /* Unlink the files with serialized changes. */
    if (*winfo).serialize_changes {
        stream_cleanup_files((*MyLogicalRepWorker).subid, (*(*winfo).shared).xid);
    }

    if !(*winfo).dsm_seg.is_null() {
        dsm_detach((*winfo).dsm_seg);
    }

    /* Remove from the worker pool. */
    ParallelApplyWorkerPool = list_delete_ptr(ParallelApplyWorkerPool, winfo.cast());

    pfree(winfo.cast());
}

/*
 * Detach the error queue for all parallel apply workers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pa_detach_all_error_mq() {
    let mut lc: *mut ListCell;

    foreach!(lc, ParallelApplyWorkerPool, {
        let winfo: *mut ParallelApplyWorkerInfo = (*lfirst(lc)).cast::<ParallelApplyWorkerInfo>();

        if !(*winfo).error_mq_handle.is_null() {
            shm_mq_detach((*winfo).error_mq_handle);
            (*winfo).error_mq_handle = null_mut();
        }
    });
}

/*
 * Check if there are any pending spooled messages.
 */
unsafe fn pa_has_spooled_message_pending() -> bool {
    let fileset_state: PartialFileSetState;

    fileset_state = pa_get_fileset_state();

    fileset_state != FS_EMPTY
}

/*
 * Replay the spooled messages once the leader apply worker has finished
 * serializing changes to the file.
 *
 * Returns false if there aren't any pending spooled messages, true otherwise.
 */
unsafe fn pa_process_spooled_messages_if_required() -> bool {
    let mut fileset_state: PartialFileSetState;

    fileset_state = pa_get_fileset_state();

    if fileset_state == FS_EMPTY {
        return false;
    }

    /*
     * If the leader apply worker is busy serializing the partial changes then
     * acquire the stream lock now and wait for the leader worker to finish
     * serializing the changes. Otherwise, the parallel apply worker won't get
     * a chance to receive a STREAM_STOP (and acquire the stream lock) until
     * the leader had serialized all changes which can lead to undetected
     * deadlock.
     *
     * Note that the fileset state can be FS_SERIALIZE_DONE once the leader
     * worker has finished serializing the changes.
     */
    if fileset_state == FS_SERIALIZE_IN_PROGRESS {
        pa_lock_stream((*MyParallelShared).xid, AccessShareLock as LOCKMODE);
        pa_unlock_stream((*MyParallelShared).xid, AccessShareLock as LOCKMODE);

        fileset_state = pa_get_fileset_state();
    }

    /*
     * We cannot read the file immediately after the leader has serialized all
     * changes to the file because there may still be messages in the memory
     * queue. We will apply all spooled messages the next time we call this
     * function and that will ensure there are no messages left in the memory
     * queue.
     */
    if fileset_state == FS_SERIALIZE_DONE {
        pa_set_fileset_state(MyParallelShared, FS_READY);
    } else if fileset_state == FS_READY {
        apply_spooled_messages(
            &raw mut (*MyParallelShared).fileset,
            (*MyParallelShared).xid,
            InvalidXLogRecPtr as XLogRecPtr,
        );
        pa_set_fileset_state(MyParallelShared, FS_EMPTY);
    }

    true
}

/*
 * Interrupt handler for main loop of parallel apply worker.
 */
unsafe fn ProcessParallelApplyInterrupts() {
    pg_func!(ProcessParallelApplyInterrupts);

    CHECK_FOR_INTERRUPTS();

    if read_volatile(&raw const ShutdownRequestPending) != 0 {
        ereport!(
            LOG,
            errmsg!(
                "logical replication parallel apply worker for subscription \"%s\" has finished",
                (*MySubscription).name
            )
        );

        proc_exit(0);
    }

    if read_volatile(&raw const ConfigReloadPending) != 0 {
        write_volatile(&raw mut ConfigReloadPending, false as sig_atomic_t);
        ProcessConfigFile(PGC_SIGHUP);
    }
}

/* Parallel apply worker main loop. */
unsafe fn LogicalParallelApplyLoop(mqh: *mut shm_mq_handle) {
    pg_func!(LogicalParallelApplyLoop);

    let mut shmq_res: shm_mq_result;
    /* uninitialized in the C; every field is set below */
    let mut errcallback: ErrorContextCallback = MaybeUninit::zeroed().assume_init();
    let oldcxt: MemoryContext = CurrentMemoryContext;

    /*
     * Init the ApplyMessageContext which we clean up after each replication
     * protocol message.
     */
    ApplyMessageContext = AllocSetContextCreate(
        ApplyContext,
        c"ApplyMessageContext",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    /*
     * Push apply error context callback. Fields will be filled while applying
     * a change.
     */
    errcallback.callback = Some(apply_error_callback);
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    loop {
        /* uninitialized in the C; filled in by shm_mq_receive */
        let mut data: *mut c_void = null_mut();
        /* uninitialized in the C; filled in by shm_mq_receive */
        let mut len: Size = 0;

        ProcessParallelApplyInterrupts();

        /* Ensure we are reading the data into our memory context. */
        MemoryContextSwitchTo(ApplyMessageContext);

        shmq_res = shm_mq_receive(mqh, &raw mut len, &raw mut data, true);

        if shmq_res == SHM_MQ_SUCCESS {
            /* uninitialized in the C; set by initReadOnlyStringInfo */
            let mut s: StringInfoData = MaybeUninit::zeroed().assume_init();
            let c: c_int;

            if len == 0 {
                elog!(ERROR, "invalid message length");
            }

            /* len is converted to the int initReadOnlyStringInfo takes */
            initReadOnlyStringInfo(&raw mut s, data.cast(), len as c_int);

            /*
             * The first byte of messages sent from leader apply worker to
             * parallel apply workers can only be PqReplMsg_WALData.
             */
            c = pq_getmsgbyte(&raw mut s);
            if c != PqReplMsg_WALData as c_int {
                elog!(ERROR, "unexpected message \"%c\"", c);
            }

            /*
             * Ignore statistics fields that have been updated by the leader
             * apply worker.
             *
             * XXX We can avoid sending the statistics fields from the leader
             * apply worker but for that, it needs to rebuild the entire
             * message by removing these fields which could be more work than
             * simply ignoring these fields in the parallel apply worker.
             */
            /* the int cursor is added to in size_t and converted back */
            s.cursor = (s.cursor as Size).wrapping_add(SIZE_STATS_MESSAGE) as c_int;

            apply_dispatch(&raw mut s);
        } else if shmq_res == SHM_MQ_WOULD_BLOCK {
            /* Replay the changes from the file, if any. */
            if !pa_process_spooled_messages_if_required() {
                let rc: c_int;

                /* Wait for more work. */
                rc = WaitLatch(
                    MyLatch,
                    WL_LATCH_SET | WL_TIMEOUT | WL_EXIT_ON_PM_DEATH,
                    1000,
                    WAIT_EVENT_LOGICAL_PARALLEL_APPLY_MAIN as uint32,
                );

                if rc & WL_LATCH_SET != 0 {
                    ResetLatch(MyLatch);
                }

                /*
                 * Force stats reporting to avoid long delays. There can be
                 * long idle gaps before the leader assigns the next
                 * transaction, and the only opportunity to report stats
                 * during such gaps is here.
                 */
                if (rc & WL_TIMEOUT != 0) && !IsTransactionState() {
                    pgstat_report_stat(true);
                }
            }
        } else {
            Assert!(shmq_res == SHM_MQ_DETACHED);

            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("lost connection to the logical replication apply worker")
            );
        }

        MemoryContextReset(ApplyMessageContext);
        MemoryContextSwitchTo(oldcxt);
    }

    /*
     * The C's code after its for (;;), which has no break, is never reached:
     *
     *	/* Pop the error context stack. */
     *	error_context_stack = errcallback.previous;
     *
     *	MemoryContextSwitchTo(oldcxt);
     */
}

/*
 * Make sure the leader apply worker tries to read from our error queue one more
 * time. This guards against the case where we exit uncleanly without sending
 * an ErrorResponse, for example because some code calls proc_exit directly.
 *
 * Also explicitly detach from dsm segment to invoke on_dsm_detach callbacks,
 * if any. See ParallelWorkerShutdown for details.
 */
#[allow(unused_variables)]
unsafe extern "C" fn pa_shutdown(code: c_int, arg: Datum) {
    SendProcSignal(
        (*MyLogicalRepWorker).leader_pid,
        PROCSIG_PARALLEL_APPLY_MESSAGE,
        INVALID_PROC_NUMBER as ProcNumber,
    );

    dsm_detach(DatumGetPointer(arg) as *mut dsm_segment);
}

/*
 * Parallel apply worker entry point.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ParallelApplyWorkerMain(main_arg: Datum) {
    pg_func!(ParallelApplyWorkerMain);

    let shared: *mut ParallelApplyWorkerShared;
    /* uninitialized in the C; filled in by memcpy */
    let mut handle: dsm_handle = 0;
    let seg: *mut dsm_segment;
    let toc: *mut shm_toc;
    let mut mq: *mut shm_mq;
    let mqh: *mut shm_mq_handle;
    let error_mqh: *mut shm_mq_handle;
    let originid: ReplOriginId;
    let worker_slot: c_int = DatumGetInt32(main_arg);
    /* uninitialized in the C; filled in by ReplicationOriginNameForLogicalRep */
    let mut originname: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];

    InitializingApplyWorker = true;

    /*
     * Setup signal handling.
     *
     * Note: We intentionally used SIGUSR2 to trigger a graceful shutdown
     * initiated by the leader apply worker. This helps to differentiate it
     * from the case where we abort the current transaction and exit on
     * receiving SIGTERM.
     */
    pqsignal(SIGHUP, Some(SignalHandlerForConfigReload));
    pqsignal(SIGUSR2, Some(SignalHandlerForShutdownRequest));
    BackgroundWorkerUnblockSignals();

    /*
     * Attach to the dynamic shared memory segment for the parallel apply, and
     * find its table of contents.
     *
     * Like parallel query, we don't need resource owner by this time. See
     * ParallelWorkerMain.
     */
    memcpy(
        (&raw mut handle).cast::<c_void>(),
        (*MyBgworkerEntry).bgw_extra.as_ptr().cast::<c_void>(),
        size_of::<dsm_handle>(),
    );
    seg = dsm_attach(handle);
    if seg.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("could not map dynamic shared memory segment")
        );
    }

    toc = shm_toc_attach(
        PG_LOGICAL_APPLY_SHM_MAGIC as uint64,
        dsm_segment_address(seg),
    );
    if toc.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("invalid magic number in dynamic shared memory segment")
        );
    }

    /* Look up the shared information. */
    shared = shm_toc_lookup(toc, PARALLEL_APPLY_KEY_SHARED as uint64, false)
        as *mut ParallelApplyWorkerShared;
    MyParallelShared = shared;

    /*
     * Attach to the message queue.
     */
    mq = shm_toc_lookup(toc, PARALLEL_APPLY_KEY_MQ as uint64, false) as *mut shm_mq;
    shm_mq_set_receiver(mq, MyProc);
    mqh = shm_mq_attach(mq, seg, null_mut());

    /*
     * Primary initialization is complete. Now, we can attach to our slot.
     * This is to ensure that the leader apply worker does not write data to
     * the uninitialized memory queue.
     */
    logicalrep_worker_attach(worker_slot);

    /*
     * Register the shutdown callback after we are attached to the worker
     * slot. This is to ensure that MyLogicalRepWorker remains valid when this
     * callback is invoked.
     */
    before_shmem_exit(Some(pa_shutdown), PointerGetDatum(seg));

    SpinLockAcquire(&raw mut (*MyParallelShared).mutex);
    (*MyParallelShared).logicalrep_worker_generation = (*MyLogicalRepWorker).generation;
    (*MyParallelShared).logicalrep_worker_slot_no = worker_slot;
    SpinLockRelease(&raw mut (*MyParallelShared).mutex);

    /*
     * Attach to the error queue.
     */
    mq = shm_toc_lookup(toc, PARALLEL_APPLY_KEY_ERROR_QUEUE as uint64, false) as *mut shm_mq;
    shm_mq_set_sender(mq, MyProc);
    error_mqh = shm_mq_attach(mq, seg, null_mut());

    pq_redirect_to_shm_mq(seg, error_mqh);
    pq_set_parallel_leader(
        (*MyLogicalRepWorker).leader_pid,
        INVALID_PROC_NUMBER as ProcNumber,
    );

    /*
     * MyLogicalRepWorker->last_send_time = MyLogicalRepWorker->last_recv_time =
     *     MyLogicalRepWorker->reply_time = 0;
     * (assigned right to left, as the C's chained assignment does)
     */
    (*MyLogicalRepWorker).reply_time = 0;
    (*MyLogicalRepWorker).last_recv_time = 0;
    (*MyLogicalRepWorker).last_send_time = 0;

    InitializeLogRepWorker();

    InitializingApplyWorker = false;

    /* Setup replication origin tracking. */
    StartTransactionCommand();
    ReplicationOriginNameForLogicalRep(
        (*MySubscription).oid,
        InvalidOid,
        originname.as_mut_ptr(),
        size_of::<[c_char; NAMEDATALEN as usize]>(),
    );
    originid = replorigin_by_name(originname.as_ptr(), false);

    /*
     * The parallel apply worker doesn't need to monopolize this replication
     * origin which was already acquired by its leader process.
     */
    replorigin_session_setup(originid, (*MyLogicalRepWorker).leader_pid);
    replorigin_xact_state.origin = originid;
    CommitTransactionCommand();

    /*
     * Setup callback for syscache so that we know when something changes in
     * the subscription relation state.
     */
    CacheRegisterSyscacheCallback(
        SUBSCRIPTIONRELMAP,
        Some(InvalidateSyncingRelStates),
        0 as Datum,
    );

    set_apply_error_context_origin(originname.as_mut_ptr());

    LogicalParallelApplyLoop(mqh);

    /*
     * The parallel apply worker must not get here because the parallel apply
     * worker will only stop when it receives a SIGTERM or SIGUSR2 from the
     * leader, or SIGINT from itself, or when there is an error. None of these
     * cases will allow the code to reach here.
     */
    Assert!(false);
}

/*
 * Handle receipt of an interrupt indicating a parallel apply worker message.
 *
 * Note: this is called within a signal handler! All we can do is set a flag
 * that will cause the next CHECK_FOR_INTERRUPTS() to invoke
 * ProcessParallelApplyMessages().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn HandleParallelApplyMessageInterrupt() {
    write_volatile(&raw mut InterruptPending, true as sig_atomic_t);
    write_volatile(&raw mut ParallelApplyMessagePending, true as sig_atomic_t);
    /* latch will be set by procsignal_sigusr1_handler */
}

/*
 * Process a single protocol message received from a single parallel apply
 * worker.
 */
unsafe fn ProcessParallelApplyMessage(msg: StringInfo) {
    pg_func!(ProcessParallelApplyMessage);

    let msgtype: c_char;

    msgtype = pq_getmsgbyte(msg) as c_char;

    match msgtype as u8 {
        PqMsg_ErrorResponse => {
            /* uninitialized in the C; filled in by pq_parse_errornotice */
            let mut edata: ErrorData = MaybeUninit::zeroed().assume_init();

            /* Parse ErrorResponse. */
            pq_parse_errornotice(msg, &raw mut edata);

            /*
             * If desired, add a context line to show that this is a
             * message propagated from a parallel apply worker. Otherwise,
             * it can sometimes be confusing to understand what actually
             * happened.
             */
            if !edata.context.is_null() {
                edata.context = psprintf!(
                    "%s\n%s",
                    edata.context,
                    gettext(c"logical replication parallel apply worker".as_ptr())
                );
            } else {
                edata.context = pstrdup(gettext(
                    c"logical replication parallel apply worker".as_ptr(),
                ));
            }

            /*
             * Context beyond that should use the error context callbacks
             * that were in effect in LogicalRepApplyLoop().
             */
            error_context_stack = apply_error_context_stack;

            /*
             * The actual error must have been reported by the parallel
             * apply worker.
             */
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("logical replication parallel apply worker exited due to error"),
                errcontext!("%s", edata.context)
            );

            /*
             * (The C falls through into the next case here; the ERROR
             * above does not return.)
             *
             * Don't need to do anything about NoticeResponse and
             * NotificationResponse as the logical replication worker doesn't
             * need to send messages to the client.
             */
        }

        PqMsg_NoticeResponse | PqMsg_NotificationResponse => {}

        _ => {
            elog!(
                ERROR,
                "unrecognized message type received from logical replication parallel apply worker: %c (message length %d bytes)",
                msgtype as c_int,
                (*msg).len
            );
        }
    }
}

/*
 * Handle any queued protocol messages received from parallel apply workers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcessParallelApplyMessages() {
    pg_func!(ProcessParallelApplyMessages);

    let mut lc: *mut ListCell;
    let oldcontext: MemoryContext;

    static mut hpam_context: MemoryContext = null_mut();

    /*
     * This is invoked from ProcessInterrupts(), and since some of the
     * functions it calls contain CHECK_FOR_INTERRUPTS(), there is a potential
     * for recursive calls if more signals are received while this runs. It's
     * unclear that recursive entry would be safe, and it doesn't seem useful
     * even if it is safe, so let's block interrupts until done.
     */
    HOLD_INTERRUPTS();

    /*
     * Moreover, CurrentMemoryContext might be pointing almost anywhere. We
     * don't want to risk leaking data into long-lived contexts, so let's do
     * our work here in a private context that we can reset on each use.
     */
    if hpam_context.is_null() {
        /* first time through? */
        hpam_context = AllocSetContextCreate(
            TopMemoryContext,
            c"ProcessParallelApplyMessages",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
    } else {
        MemoryContextReset(hpam_context);
    }

    oldcontext = MemoryContextSwitchTo(hpam_context);

    write_volatile(&raw mut ParallelApplyMessagePending, false as sig_atomic_t);

    foreach!(lc, ParallelApplyWorkerPool, {
        let res: shm_mq_result;
        /* uninitialized in the C; filled in by shm_mq_receive */
        let mut nbytes: Size = 0;
        /* uninitialized in the C; filled in by shm_mq_receive */
        let mut data: *mut c_void = null_mut();
        let winfo: *mut ParallelApplyWorkerInfo = (*lfirst(lc)).cast::<ParallelApplyWorkerInfo>();

        /*
         * The leader will detach from the error queue and set it to NULL
         * before preparing to stop all parallel apply workers, so we don't
         * need to handle error messages anymore. See
         * logicalrep_worker_detach.
         */
        if (*winfo).error_mq_handle.is_null() {
            continue;
        }

        res = shm_mq_receive(
            (*winfo).error_mq_handle,
            &raw mut nbytes,
            &raw mut data,
            true,
        );

        if res == SHM_MQ_WOULD_BLOCK {
            continue;
        } else if res == SHM_MQ_SUCCESS {
            let mut msg = MaybeUninit::<StringInfoData>::uninit();

            initStringInfo(msg.as_mut_ptr());
            /* nbytes is converted to the int appendBinaryStringInfo takes */
            appendBinaryStringInfo(msg.as_mut_ptr(), data, nbytes as c_int);
            ProcessParallelApplyMessage(msg.as_mut_ptr());
            pfree((*msg.as_ptr()).data as *mut c_void);
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("lost connection to the logical replication parallel apply worker")
            );
        }
    });

    MemoryContextSwitchTo(oldcontext);

    /* Might as well clear the context on our way out */
    MemoryContextReset(hpam_context);

    RESUME_INTERRUPTS();
}

/*
 * Send the data to the specified parallel apply worker via shared-memory
 * queue.
 *
 * Returns false if the attempt to send data via shared memory times out, true
 * otherwise.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pa_send_data(
    winfo: *mut ParallelApplyWorkerInfo,
    nbytes: Size,
    data: *const c_void,
) -> bool {
    pg_func!(pa_send_data);

    let mut rc: c_int;
    let mut result: shm_mq_result;
    let mut startTime: TimestampTz = 0;

    Assert!(!IsTransactionState());
    Assert!(!(*winfo).serialize_changes);

    /*
     * We don't try to send data to parallel worker for 'immediate' mode. This
     * is primarily used for testing purposes.
     */
    if unlikely(
        debug_logical_replication_streaming == DEBUG_LOGICAL_REP_STREAMING_IMMEDIATE as c_int,
    ) {
        return false;
    }

    /*
     * This timeout is a bit arbitrary but testing revealed that it is sufficient
     * to send the message unless the parallel apply worker is waiting on some
     * lock or there is a serious resource crunch. See the comments atop this file
     * to know why we are using a non-blocking way to send the message.
     */
    /* #define SHM_SEND_RETRY_INTERVAL_MS 1000 */
    const SHM_SEND_RETRY_INTERVAL_MS: c_int = 1000;
    /* #define SHM_SEND_TIMEOUT_MS		(10000 - SHM_SEND_RETRY_INTERVAL_MS) */
    const SHM_SEND_TIMEOUT_MS: c_int = 10000 - SHM_SEND_RETRY_INTERVAL_MS;

    loop {
        result = shm_mq_send((*winfo).mq_handle, nbytes, data, true, true);

        if result == SHM_MQ_SUCCESS {
            return true;
        } else if result == SHM_MQ_DETACHED {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("could not send data to shared-memory queue")
            );
        }

        Assert!(result == SHM_MQ_WOULD_BLOCK);

        /* Wait before retrying. */
        rc = WaitLatch(
            MyLatch,
            WL_LATCH_SET | WL_TIMEOUT | WL_EXIT_ON_PM_DEATH,
            SHM_SEND_RETRY_INTERVAL_MS as c_long,
            WAIT_EVENT_LOGICAL_APPLY_SEND_DATA as uint32,
        );

        if rc & WL_LATCH_SET != 0 {
            ResetLatch(MyLatch);
            CHECK_FOR_INTERRUPTS();
        }

        if startTime == 0 {
            startTime = GetCurrentTimestamp();
        } else if TimestampDifferenceExceeds(startTime, GetCurrentTimestamp(), SHM_SEND_TIMEOUT_MS)
        {
            return false;
        }
    }
}

/*
 * Switch to PARTIAL_SERIALIZE mode for the current transaction -- this means
 * that the current data and any subsequent data for this transaction will be
 * serialized to a file. This is done to prevent possible deadlocks with
 * another parallel apply worker (refer to the comments atop this file).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pa_switch_to_partial_serialize(
    winfo: *mut ParallelApplyWorkerInfo,
    stream_locked: bool,
) {
    pg_func!(pa_switch_to_partial_serialize);

    ereport!(
        LOG,
        errmsg!(
            "logical replication apply worker will serialize the remaining changes of remote transaction %u to a file",
            (*(*winfo).shared).xid
        )
    );

    /*
     * The parallel apply worker could be stuck for some reason (say waiting
     * on some lock by other backend), so stop trying to send data directly to
     * it and start serializing data to the file instead.
     */
    (*winfo).serialize_changes = true;

    /* Initialize the stream fileset. */
    stream_start_internal((*(*winfo).shared).xid, true);

    /*
     * Acquires the stream lock if not already to make sure that the parallel
     * apply worker will wait for the leader to release the stream lock until
     * the end of the transaction.
     */
    if !stream_locked {
        pa_lock_stream((*(*winfo).shared).xid, AccessExclusiveLock as LOCKMODE);
    }

    pa_set_fileset_state((*winfo).shared, FS_SERIALIZE_IN_PROGRESS);
}

/*
 * Wait until the parallel apply worker's transaction state has reached or
 * exceeded the given xact_state.
 */
unsafe fn pa_wait_for_xact_state(
    winfo: *mut ParallelApplyWorkerInfo,
    xact_state: ParallelTransState,
) {
    loop {
        /*
         * Stop if the transaction state has reached or exceeded the given
         * xact_state.
         */
        if pa_get_xact_state((*winfo).shared) >= xact_state {
            break;
        }

        /* Wait to be signalled. */
        let _ = WaitLatch(
            MyLatch,
            WL_LATCH_SET | WL_TIMEOUT | WL_EXIT_ON_PM_DEATH,
            10,
            WAIT_EVENT_LOGICAL_PARALLEL_APPLY_STATE_CHANGE as uint32,
        );

        /* Reset the latch so we don't spin. */
        ResetLatch(MyLatch);

        /* An interrupt may have occurred while we were waiting. */
        CHECK_FOR_INTERRUPTS();
    }
}

/*
 * Wait until the parallel apply worker's transaction finishes.
 */
unsafe fn pa_wait_for_xact_finish(winfo: *mut ParallelApplyWorkerInfo) {
    pg_func!(pa_wait_for_xact_finish);

    /*
     * Wait until the parallel apply worker set the state to
     * PARALLEL_TRANS_STARTED which means it has acquired the transaction
     * lock. This is to prevent leader apply worker from acquiring the
     * transaction lock earlier than the parallel apply worker.
     */
    pa_wait_for_xact_state(winfo, PARALLEL_TRANS_STARTED);

    /*
     * Wait for the transaction lock to be released. This is required to
     * detect deadlock among leader and parallel apply workers. Refer to the
     * comments atop this file.
     */
    pa_lock_transaction((*(*winfo).shared).xid, AccessShareLock as LOCKMODE);
    pa_unlock_transaction((*(*winfo).shared).xid, AccessShareLock as LOCKMODE);

    /*
     * Check if the state becomes PARALLEL_TRANS_FINISHED in case the parallel
     * apply worker failed while applying changes causing the lock to be
     * released.
     */
    if pa_get_xact_state((*winfo).shared) != PARALLEL_TRANS_FINISHED {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("lost connection to the logical replication parallel apply worker")
        );
    }
}

/*
 * Set the transaction state for a given parallel apply worker.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pa_set_xact_state(
    wshared: *mut ParallelApplyWorkerShared,
    xact_state: ParallelTransState,
) {
    SpinLockAcquire(&raw mut (*wshared).mutex);
    (*wshared).xact_state = xact_state;
    SpinLockRelease(&raw mut (*wshared).mutex);
}

/*
 * Get the transaction state for a given parallel apply worker.
 */
unsafe fn pa_get_xact_state(wshared: *mut ParallelApplyWorkerShared) -> ParallelTransState {
    let xact_state: ParallelTransState;

    SpinLockAcquire(&raw mut (*wshared).mutex);
    xact_state = (*wshared).xact_state;
    SpinLockRelease(&raw mut (*wshared).mutex);

    xact_state
}

/*
 * Cache the parallel apply worker information.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pa_set_stream_apply_worker(winfo: *mut ParallelApplyWorkerInfo) {
    stream_apply_worker = winfo;
}

/*
 * Form a unique savepoint name for the streaming transaction.
 *
 * Note that different subscriptions for publications on different nodes can
 * receive same remote xid, so we need to use subscription id along with it.
 *
 * Returns the name in the supplied buffer.
 */
unsafe fn pa_savepoint_name(suboid: Oid, xid: TransactionId, spname: *mut c_char, szsp: Size) {
    snprintf!(spname, szsp, "pg_sp_%u_%u", suboid, xid);
}

/*
 * Define a savepoint for a subxact in parallel apply worker if needed.
 *
 * The parallel apply worker can figure out if a new subtransaction was
 * started by checking if the new change arrived with a different xid. In that
 * case define a named savepoint, so that we are able to rollback to it
 * if required.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pa_start_subtrans(current_xid: TransactionId, top_xid: TransactionId) {
    pg_func!(pa_start_subtrans);

    if current_xid != top_xid && !list_member_xid(subxactlist, current_xid) {
        let oldctx: MemoryContext;
        /* uninitialized in the C; filled in by pa_savepoint_name */
        let mut spname: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];

        pa_savepoint_name(
            (*MySubscription).oid,
            current_xid,
            spname.as_mut_ptr(),
            size_of::<[c_char; NAMEDATALEN as usize]>(),
        );

        elog!(
            DEBUG1,
            "defining savepoint %s in logical replication parallel apply worker",
            spname.as_ptr()
        );

        /* We must be in transaction block to define the SAVEPOINT. */
        if !IsTransactionBlock() {
            if !IsTransactionState() {
                StartTransactionCommand();
            }

            BeginTransactionBlock();
            CommitTransactionCommand();
        }

        DefineSavepoint(spname.as_ptr());

        /*
         * CommitTransactionCommand is needed to start a subtransaction after
         * issuing a SAVEPOINT inside a transaction block (see
         * StartSubTransaction()).
         */
        CommitTransactionCommand();

        oldctx = MemoryContextSwitchTo(TopTransactionContext);
        subxactlist = lappend_xid(subxactlist, current_xid);
        MemoryContextSwitchTo(oldctx);
    }
}

/* Reset the list that maintains subtransactions. */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pa_reset_subtrans() {
    /*
     * We don't need to free this explicitly as the allocated memory will be
     * freed at the transaction end.
     */
    subxactlist = NIL;
}

/*
 * Handle STREAM ABORT message when the transaction was applied in a parallel
 * apply worker.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pa_stream_abort(abort_data: *mut LogicalRepStreamAbortData) {
    pg_func!(pa_stream_abort);

    let xid: TransactionId = (*abort_data).xid;
    let subxid: TransactionId = (*abort_data).subxid;

    /*
     * Update origin state so we can restart streaming from correct position
     * in case of crash.
     */
    replorigin_xact_state.origin_lsn = (*abort_data).abort_lsn;
    replorigin_xact_state.origin_timestamp = (*abort_data).abort_time;

    /*
     * If the two XIDs are the same, it's in fact abort of toplevel xact, so
     * just free the subxactlist.
     */
    if subxid == xid {
        pa_set_xact_state(MyParallelShared, PARALLEL_TRANS_FINISHED);

        /*
         * Release the lock as we might be processing an empty streaming
         * transaction in which case the lock won't be released during
         * transaction rollback.
         *
         * Note that it's ok to release the transaction lock before aborting
         * the transaction because even if the parallel apply worker dies due
         * to crash or some other reason, such a transaction would still be
         * considered aborted.
         */
        pa_unlock_transaction(xid, AccessExclusiveLock as LOCKMODE);

        AbortCurrentTransaction();

        if IsTransactionBlock() {
            EndTransactionBlock(false);
            CommitTransactionCommand();
        }

        pa_reset_subtrans();

        pgstat_report_activity(STATE_IDLE, core::ptr::null());
    } else {
        /* OK, so it's a subxact. Rollback to the savepoint. */
        let mut i: c_int;
        /* uninitialized in the C; filled in by pa_savepoint_name */
        let mut spname: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];

        pa_savepoint_name(
            (*MySubscription).oid,
            subxid,
            spname.as_mut_ptr(),
            size_of::<[c_char; NAMEDATALEN as usize]>(),
        );

        elog!(
            DEBUG1,
            "rolling back to savepoint %s in logical replication parallel apply worker",
            spname.as_ptr()
        );

        /*
         * Search the subxactlist, determine the offset tracked for the
         * subxact, and truncate the list.
         *
         * Note that for an empty sub-transaction we won't find the subxid
         * here.
         */
        i = list_length(subxactlist) - 1;
        while i >= 0 {
            let xid_tmp: TransactionId = *lfirst_xid(list_nth_cell(subxactlist, i));

            if xid_tmp == subxid {
                RollbackToSavepoint(spname.as_ptr());
                CommitTransactionCommand();
                subxactlist = list_truncate(subxactlist, i);
                break;
            }
            i -= 1;
        }
    }
}

/*
 * Set the fileset state for a particular parallel apply worker. The fileset
 * will be set once the leader worker serialized all changes to the file
 * so that it can be used by parallel apply worker.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pa_set_fileset_state(
    wshared: *mut ParallelApplyWorkerShared,
    fileset_state: PartialFileSetState,
) {
    SpinLockAcquire(&raw mut (*wshared).mutex);
    (*wshared).fileset_state = fileset_state;

    if fileset_state == FS_SERIALIZE_DONE {
        Assert!(am_leader_apply_worker());
        Assert!(!(*MyLogicalRepWorker).stream_fileset.is_null());
        (*wshared).fileset = *(*MyLogicalRepWorker).stream_fileset;
    }

    SpinLockRelease(&raw mut (*wshared).mutex);
}

/*
 * Get the fileset state for the current parallel apply worker.
 */
unsafe fn pa_get_fileset_state() -> PartialFileSetState {
    let fileset_state: PartialFileSetState;

    Assert!(am_parallel_apply_worker());

    SpinLockAcquire(&raw mut (*MyParallelShared).mutex);
    fileset_state = (*MyParallelShared).fileset_state;
    SpinLockRelease(&raw mut (*MyParallelShared).mutex);

    fileset_state
}

/*
 * Helper functions to acquire and release a lock for each stream block.
 *
 * Set locktag_field4 to PARALLEL_APPLY_LOCK_STREAM to indicate that it's a
 * stream lock.
 *
 * Refer to the comments atop this file to see how the stream lock is used.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pa_lock_stream(xid: TransactionId, lockmode: LOCKMODE) {
    LockApplyTransactionForSession(
        (*MyLogicalRepWorker).subid,
        xid,
        PARALLEL_APPLY_LOCK_STREAM as uint16,
        lockmode,
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pa_unlock_stream(xid: TransactionId, lockmode: LOCKMODE) {
    UnlockApplyTransactionForSession(
        (*MyLogicalRepWorker).subid,
        xid,
        PARALLEL_APPLY_LOCK_STREAM as uint16,
        lockmode,
    );
}

/*
 * Helper functions to acquire and release a lock for each local transaction
 * apply.
 *
 * Set locktag_field4 to PARALLEL_APPLY_LOCK_XACT to indicate that it's a
 * transaction lock.
 *
 * Note that all the callers must pass a remote transaction ID instead of a
 * local transaction ID as xid. This is because the local transaction ID will
 * only be assigned while applying the first change in the parallel apply but
 * it's possible that the first change in the parallel apply worker is blocked
 * by a concurrently executing transaction in another parallel apply worker. We
 * can only communicate the local transaction id to the leader after applying
 * the first change so it won't be able to wait after sending the xact finish
 * command using this lock.
 *
 * Refer to the comments atop this file to see how the transaction lock is
 * used.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pa_lock_transaction(xid: TransactionId, lockmode: LOCKMODE) {
    LockApplyTransactionForSession(
        (*MyLogicalRepWorker).subid,
        xid,
        PARALLEL_APPLY_LOCK_XACT as uint16,
        lockmode,
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pa_unlock_transaction(xid: TransactionId, lockmode: LOCKMODE) {
    UnlockApplyTransactionForSession(
        (*MyLogicalRepWorker).subid,
        xid,
        PARALLEL_APPLY_LOCK_XACT as uint16,
        lockmode,
    );
}

/*
 * Decrement the number of pending streaming blocks and wait on the stream lock
 * if there is no pending block available.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pa_decr_and_wait_stream_block() {
    pg_func!(pa_decr_and_wait_stream_block);

    Assert!(am_parallel_apply_worker());

    /*
     * It is only possible to not have any pending stream chunks when we are
     * applying spooled messages.
     */
    if pg_atomic_read_u32(&raw mut (*MyParallelShared).pending_stream_count) == 0 {
        if pa_has_spooled_message_pending() {
            return;
        }

        elog!(ERROR, "invalid pending streaming chunk 0");
    }

    if pg_atomic_sub_fetch_u32(&raw mut (*MyParallelShared).pending_stream_count, 1) == 0 {
        pa_lock_stream((*MyParallelShared).xid, AccessShareLock as LOCKMODE);
        pa_unlock_stream((*MyParallelShared).xid, AccessShareLock as LOCKMODE);
    }
}

/*
 * Finish processing the streaming transaction in the leader apply worker.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pa_xact_finish(
    winfo: *mut ParallelApplyWorkerInfo,
    remote_lsn: XLogRecPtr,
) {
    Assert!(am_leader_apply_worker());

    /*
     * Unlock the shared object lock so that parallel apply worker can
     * continue to receive and apply changes.
     */
    pa_unlock_stream((*(*winfo).shared).xid, AccessExclusiveLock as LOCKMODE);

    /*
     * Wait for that worker to finish. This is necessary to maintain commit
     * order which avoids failures due to transaction dependencies and
     * deadlocks.
     */
    pa_wait_for_xact_finish(winfo);

    if XLogRecPtrIsValid(remote_lsn) {
        store_flush_position(remote_lsn, (*(*winfo).shared).last_commit_end);
    }

    pa_free_worker(winfo);
}
