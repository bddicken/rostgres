/*-------------------------------------------------------------------------
 *
 * checkpointer.rs
 *
 * The checkpointer is new as of Postgres 9.2.  It handles all checkpoints.
 * Checkpoints are automatically dispatched after a certain amount of time has
 * elapsed since the last one, and it can be signaled to perform requested
 * checkpoints as well.  (The GUC parameter that mandates a checkpoint every
 * so many WAL segments is implemented by having backends signal when they
 * fill WAL segments; the checkpointer itself doesn't watch for the
 * condition.)
 *
 * The normal termination sequence is that checkpointer is instructed to
 * execute the shutdown checkpoint by SIGINT.  After that checkpointer waits
 * to be terminated via SIGUSR2, which instructs the checkpointer to exit(0).
 * All backends must be stopped before SIGINT or SIGUSR2 is issued!
 *
 * Emergency termination is by SIGQUIT; like any backend, the checkpointer
 * will simply abort and exit on SIGQUIT.
 *
 * If the checkpointer exits unexpectedly, the postmaster treats that the same
 * as a backend crash: shared memory may be corrupted, so remaining backends
 * should be killed by SIGQUIT and then a recovery cycle started.  (Even if
 * shared memory isn't corrupted, we have lost information about which
 * files need to be fsync'd for the next checkpoint, and so a system
 * restart needs to be forced.)
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/postmaster/checkpointer.rs
 *
 * Ported from checkpointer.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * ShutdownXLOGPending is volatile sig_atomic_t in the C, because a signal
 * handler sets it, and so are ShutdownRequestPending, ConfigReloadPending
 * (interrupt.c), ProcSignalBarrierPending and LogMemoryContextPending
 * (globals.c): every access is a read_volatile or a write_volatile.  So is
 * every read the C makes through a `volatile CheckpointerShmemStruct *` or a
 * `volatile PROC_HDR *`.  The fields the C reads and writes between
 * SpinLockAcquire() and SpinLockRelease() are plain accesses, as in the C:
 * the spinlock twins are compiler barriers.
 *
 * The sigsetjmp() block of CheckpointerMain is sigsetjmp_block()
 * (port/RULES.md, section 7).  checkpointer_context is assigned before the
 * block and read only by the recovery code; ckpt_active, which both use, is
 * a static.  The rest holds both loops, the setting of ExitOnAnyError,
 * ShutdownXLOG() and proc_exit(0).
 *
 * The requests[] ring buffer of CheckpointerShmemStruct is a flexible array
 * member, addressed through requests_at(), which computes the element's
 * address as the C does, without a bounds check.  A request is copied from
 * one slot to another with copy_nonoverlapping(), a byte copy, so that its
 * padding bytes (four, after `type`) go with it, as the C's struct
 * assignment (a memcpy) takes them: CompactCheckpointerRequestQueue() hashes
 * the whole struct, padding included.
 *
 * The ring's positions (head, tail, the copies read_idx and write_idx) and
 * its count are values from shared memory, so their increments and
 * decrements wrap, as the C's int arithmetic does; `%` by max_requests,
 * which CheckpointerShmemInit sets to at least NBuffers' minimum of 16, is
 * the C's.
 */

use core::ffi::*;
use core::mem::{offset_of, size_of};
use core::ptr::{copy_nonoverlapping, null_mut, read_volatile, write_volatile};

use pg_sys::libc::strcmp;
use pg_sys::*;

pg_check_decl!(CheckpointerMain(_, _));
pg_check_decl!(CheckpointWriteDelay(_, _));
pg_check_decl!(ExecCheckpoint(_, _));
pg_check_decl!(RequestCheckpoint(_));
pg_check_decl!(ForwardSyncRequest(_, _));
pg_check_decl!(AbsorbSyncRequests());
pg_check_decl!(FirstCallSinceLastCheckpoint());
pg_check_decl!(WakeupCheckpointer());

/*----------
 * Shared memory area for communication between checkpointer and backends
 *
 * The ckpt counters allow backends to watch for completion of a checkpoint
 * request they send.  Here's how it works:
 *	* At start of a checkpoint, checkpointer reads (and clears) the request
 *	  flags and increments ckpt_started, while holding ckpt_lck.
 *	* On completion of a checkpoint, checkpointer sets ckpt_done to
 *	  equal ckpt_started.
 *	* On failure of a checkpoint, checkpointer increments ckpt_failed
 *	  and sets ckpt_done to equal ckpt_started.
 *
 * The algorithm for backends is:
 *	1. Record current values of ckpt_failed and ckpt_started, and
 *	   set request flags, while holding ckpt_lck.
 *	2. Send signal to request checkpoint.
 *	3. Sleep until ckpt_started changes.  Now you know a checkpoint has
 *	   begun since you started this algorithm (although *not* that it was
 *	   specifically initiated by your signal), and that it is using your flags.
 *	4. Record new value of ckpt_started.
 *	5. Sleep until ckpt_done >= saved value of ckpt_started.  (Use modulo
 *	   arithmetic here in case counters wrap around.)  Now you know a
 *	   checkpoint has started and completed, but not whether it was
 *	   successful.
 *	6. If ckpt_failed is different from the originally saved value,
 *	   assume request failed; otherwise it was definitely successful.
 *
 * ckpt_flags holds the OR of the checkpoint request flags sent by all
 * requesting backends since the last checkpoint start.  The flags are
 * chosen so that OR'ing is the correct way to combine multiple requests.
 *
 * The requests array holds fsync requests sent by backends and not yet
 * absorbed by the checkpointer.
 *
 * Unlike the checkpoint fields, requests related fields are protected by
 * CheckpointerCommLock.
 *----------
 */
#[repr(C)]
#[derive(Clone, Copy)]
struct CheckpointerRequest {
    type_: SyncRequestType, /* request type */
    ftag: FileTag,          /* file identifier */
}

/* the layout of the C's struct (checked against the C with offsetof) */
const _: () = assert!(size_of::<CheckpointerRequest>() == 32);
const _: () = assert!(offset_of!(CheckpointerRequest, type_) == 0);
const _: () = assert!(offset_of!(CheckpointerRequest, ftag) == 8);

#[repr(C)]
struct CheckpointerShmemStruct {
    checkpointer_pid: pid_t, /* PID (0 if not started) */

    ckpt_lck: slock_t, /* protects all the ckpt_* fields */

    ckpt_started: c_int, /* advances when checkpoint starts */
    ckpt_done: c_int,    /* advances when checkpoint done */
    ckpt_failed: c_int,  /* advances when checkpoint fails */

    ckpt_flags: c_int, /* checkpoint flags, as defined in xlog.h */

    start_cv: ConditionVariable, /* signaled when ckpt_started advances */
    done_cv: ConditionVariable,  /* signaled when ckpt_done advances */

    num_requests: c_int, /* current # of requests */
    max_requests: c_int, /* allocated array size */

    head: c_int, /* Index of the first request in the ring
                  * buffer */
    tail: c_int, /* Index of the last request in the ring
                  * buffer */

    /* The ring buffer of pending checkpointer requests */
    requests: [CheckpointerRequest; 0],
}

/* the layout of the C's struct (checked against the C with offsetof) */
const _: () = assert!(size_of::<CheckpointerShmemStruct>() == 64);
const _: () = assert!(offset_of!(CheckpointerShmemStruct, checkpointer_pid) == 0);
const _: () = assert!(offset_of!(CheckpointerShmemStruct, ckpt_lck) == 4);
const _: () = assert!(offset_of!(CheckpointerShmemStruct, ckpt_started) == 8);
const _: () = assert!(offset_of!(CheckpointerShmemStruct, ckpt_done) == 12);
const _: () = assert!(offset_of!(CheckpointerShmemStruct, ckpt_failed) == 16);
const _: () = assert!(offset_of!(CheckpointerShmemStruct, ckpt_flags) == 20);
const _: () = assert!(offset_of!(CheckpointerShmemStruct, start_cv) == 24);
const _: () = assert!(offset_of!(CheckpointerShmemStruct, done_cv) == 36);
const _: () = assert!(offset_of!(CheckpointerShmemStruct, num_requests) == 48);
const _: () = assert!(offset_of!(CheckpointerShmemStruct, max_requests) == 52);
const _: () = assert!(offset_of!(CheckpointerShmemStruct, head) == 56);
const _: () = assert!(offset_of!(CheckpointerShmemStruct, tail) == 60);
const _: () = assert!(offset_of!(CheckpointerShmemStruct, requests) == 64);

static mut CheckpointerShmem: *mut CheckpointerShmemStruct = null_mut();

/* &CheckpointerShmem->requests[i] */
#[inline(always)]
unsafe fn requests_at(i: c_int) -> *mut CheckpointerRequest {
    (&raw mut (*CheckpointerShmem).requests)
        .cast::<CheckpointerRequest>()
        .offset(i as isize)
}

/*
 * static void CheckpointerShmemRequest(void *arg);
 * static void CheckpointerShmemInit(void *arg);
 */

#[unsafe(no_mangle)]
pub static CheckpointerShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(CheckpointerShmemRequest),
    init_fn: Some(CheckpointerShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* CheckpointerShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::CheckpointerShmemCallbacks,
            &raw const CheckpointerShmemCallbacks,
        ];
    }
};

/* interval for calling AbsorbSyncRequests in CheckpointWriteDelay */
const WRITES_PER_ABSORB: c_int = 1000;

/* Maximum number of checkpointer requests to process in one batch */
const CKPT_REQ_BATCH_SIZE: c_int = 10000;

/* Max number of requests the checkpointer request queue can hold */
const MAX_CHECKPOINT_REQUESTS: c_int = 10000000;

/*
 * GUC parameters
 */
#[unsafe(no_mangle)]
pub static mut CheckPointTimeout: c_int = 300;
#[unsafe(no_mangle)]
pub static mut CheckPointWarning: c_int = 30;
#[unsafe(no_mangle)]
pub static mut CheckPointCompletionTarget: f64 = 0.9;

/* the GUC variables have the types postmaster/bgwriter.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::CheckPointTimeout,
            &raw mut CheckPointTimeout,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::CheckPointWarning,
            &raw mut CheckPointWarning,
        ];
        let _: [*mut f64; 2] = [
            &raw mut pg_sys::CheckPointCompletionTarget,
            &raw mut CheckPointCompletionTarget,
        ];
    }
};

/*
 * Private state
 */
static mut ckpt_active: bool = false;
static mut ShutdownXLOGPending: sig_atomic_t = false as sig_atomic_t;

/* these values are valid when ckpt_active is true: */
static mut ckpt_start_time: pg_time_t = 0;
static mut ckpt_start_recptr: XLogRecPtr = 0;
static mut ckpt_cached_elapsed: f64 = 0.0;

static mut last_checkpoint_time: pg_time_t = 0;
static mut last_xlog_switch_time: pg_time_t = 0;

/* Prototypes for private functions */

/*
 * static void ProcessCheckpointerInterrupts(void);
 * static void CheckArchiveTimeout(void);
 * static bool IsCheckpointOnSchedule(double progress);
 * static bool FastCheckpointRequested(void);
 * static bool CompactCheckpointerRequestQueue(void);
 * static void UpdateSharedMemoryConfig(void);
 */

/* Signal handlers */

/* static void ReqShutdownXLOG(SIGNAL_ARGS); */

/*
 * Main entry point for checkpointer process
 *
 * This is invoked from AuxiliaryProcessMain, which has already created the
 * basic execution environment, but not enabled signals yet.
 */
/* the C resets chkpt_or_rstpt_timed and chkpt_or_rstpt_requested after
 * reading them, and initializes ckpt_performed: stores that are never read */
#[allow(unused_assignments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckpointerMain(_startup_data: *const c_void, startup_data_len: usize) {
    pg_func!(CheckpointerMain);
    /* sigjmp_buf local_sigjmp_buf: in sigsetjmp_block() */
    let checkpointer_context: MemoryContext;

    Assert!(startup_data_len == 0);

    AuxiliaryProcessMainCommon();

    (*CheckpointerShmem).checkpointer_pid = MyProcPid;

    /*
     * Properly accept or ignore signals the postmaster might send us
     *
     * Note: we deliberately ignore SIGTERM, because during a standard Unix
     * system shutdown cycle, init will SIGTERM all processes at once.  We
     * want to wait for the backends to exit, whereupon the postmaster will
     * tell us it's okay to shut down (via SIGUSR2).
     */
    pqsignal(SIGHUP, Some(SignalHandlerForConfigReload));
    pqsignal(SIGINT, Some(ReqShutdownXLOG));
    pqsignal(SIGTERM, PG_SIG_IGN()); /* ignore SIGTERM */
    /* SIGQUIT handler was already set up by InitPostmasterChild */
    pqsignal(SIGALRM, PG_SIG_IGN());
    pqsignal(SIGPIPE, PG_SIG_IGN());
    pqsignal(SIGUSR1, Some(procsignal_sigusr1_handler));
    pqsignal(SIGUSR2, Some(SignalHandlerForShutdownRequest));

    /*
     * Reset some signals that are accepted by postmaster but not here
     */
    pqsignal(SIGCHLD, PG_SIG_DFL());

    /*
     * Initialize so that first time-driven event happens at the correct time.
     */
    last_xlog_switch_time = time(null_mut()) as pg_time_t;
    last_checkpoint_time = last_xlog_switch_time;

    /*
     * Write out stats after shutdown. This needs to be called by exactly one
     * process during a normal shutdown, and since checkpointer is shut down
     * very late...
     *
     * While e.g. walsenders are active after the shutdown checkpoint has been
     * written (and thus could produce more stats), checkpointer stays around
     * after the shutdown checkpoint has been written. postmaster will only
     * signal checkpointer to exit after all processes that could emit stats
     * have been shut down.
     */
    before_shmem_exit(Some(pgstat_before_server_shutdown), 0 as Datum);

    /*
     * Create a memory context that we will do all our work in.  We do this so
     * that we can reset the context during error recovery and thereby avoid
     * possible memory leaks.  Formerly this code just ran in
     * TopMemoryContext, but resetting that would be a really bad idea.
     */
    checkpointer_context = AllocSetContextCreate(
        TopMemoryContext,
        c"Checkpointer",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    MemoryContextSwitchTo(checkpointer_context);

    /*
     * If an exception is encountered, processing resumes here.
     *
     * You might wonder why this isn't coded as an infinite loop around a
     * PG_TRY construct.  The reason is that this is the bottom of the
     * exception stack, and so with PG_TRY there would be no exception handler
     * in force at all during the CATCH part.  By leaving the outermost setjmp
     * always active, we have at least some chance of recovering from an error
     * during error recovery.  (If we get into an infinite loop thereby, it
     * will soon be stopped by overflow of elog.c's internal state stack.)
     *
     * Note that we use sigsetjmp(..., 1), so that the prevailing signal mask
     * (to wit, BlockSig) will be restored when longjmp'ing to here.  Thus,
     * signals other than SIGQUIT will be blocked until we complete error
     * recovery.  It might seem that this policy makes the HOLD_INTERRUPTS()
     * call redundant, but it is not since InterruptPending might be set
     * already.
     */
    sigsetjmp_block(
        || {
            /* Since not using PG_TRY, must reset error stack by hand */
            error_context_stack = null_mut();

            /* Prevent interrupts while cleaning up */
            HOLD_INTERRUPTS();

            /* Report the error to the server log */
            EmitErrorReport();

            /*
             * These operations are really just a minimal subset of
             * AbortTransaction().  We don't have very many resources to worry
             * about in checkpointer, but we do have LWLocks, buffers, and temp
             * files.
             */
            LWLockReleaseAll();
            ConditionVariableCancelSleep();
            pgstat_report_wait_end();
            pgaio_error_cleanup();
            UnlockBuffers();
            ReleaseAuxProcessResources(false);
            AtEOXact_Buffers(false);
            AtEOXact_SMgr();
            AtEOXact_Files(false);
            AtEOXact_HashTables(false);

            /* Warn any waiting backends that the checkpoint failed. */
            if ckpt_active {
                SpinLockAcquire(&raw mut (*CheckpointerShmem).ckpt_lck);
                (*CheckpointerShmem).ckpt_failed = (*CheckpointerShmem).ckpt_failed.wrapping_add(1);
                (*CheckpointerShmem).ckpt_done = (*CheckpointerShmem).ckpt_started;
                SpinLockRelease(&raw mut (*CheckpointerShmem).ckpt_lck);

                ConditionVariableBroadcast(&raw mut (*CheckpointerShmem).done_cv);

                ckpt_active = false;
            }

            /*
             * Now return to normal top-level context and clear ErrorContext for
             * next time.
             */
            MemoryContextSwitchTo(checkpointer_context);
            FlushErrorState();

            /* Flush any leaked data in the top-level context */
            MemoryContextReset(checkpointer_context);

            /* Now we can allow interrupts again */
            RESUME_INTERRUPTS();

            /*
             * Sleep at least 1 second after any error.  A write error is likely
             * to be repeated, and we don't want to be filling the error logs as
             * fast as we can.
             */
            pg_usleep(1000000 as c_long);
        },
        || {
            /* We can now handle ereport(ERROR) */
            /* PG_exception_stack = &local_sigjmp_buf; (sigsetjmp_block's) */

            /*
             * Unblock signals (they were blocked when the postmaster forked us)
             */
            sigprocmask(SIG_SETMASK, &raw const UnBlockSig, null_mut());

            /*
             * Ensure all shared memory values are set correctly for the config. Doing
             * this here ensures no race conditions from other concurrent updaters.
             */
            UpdateSharedMemoryConfig();

            /*
             * Advertise our proc number that backends can use to wake us up while
             * we're sleeping.
             */
            (*ProcGlobal).checkpointerProc = MyProcNumber;

            /*
             * Loop until we've been asked to write the shutdown checkpoint or
             * terminate.
             */
            loop {
                let mut do_checkpoint: bool = false;
                let mut flags: c_int = 0;
                let mut now: pg_time_t;
                let mut elapsed_secs: c_int;
                let mut cur_timeout: c_int;
                let mut chkpt_or_rstpt_requested: bool = false;
                let mut chkpt_or_rstpt_timed: bool = false;

                /* Clear any already-pending wakeups */
                ResetLatch(MyLatch);

                /*
                 * Process any requests or signals received recently.
                 */
                AbsorbSyncRequests();

                ProcessCheckpointerInterrupts();
                if read_volatile(&raw const ShutdownXLOGPending) != 0
                    || read_volatile(&raw const ShutdownRequestPending) != 0
                {
                    break;
                }

                /*
                 * Detect a pending checkpoint request by checking whether the flags
                 * word in shared memory is nonzero.  We shouldn't need to acquire the
                 * ckpt_lck for this.
                 */
                if read_volatile(&raw const (*CheckpointerShmem).ckpt_flags) != 0 {
                    do_checkpoint = true;
                    chkpt_or_rstpt_requested = true;
                }

                /*
                 * Force a checkpoint if too much time has elapsed since the last one.
                 * Note that we count a timed checkpoint in stats only when this
                 * occurs without an external request, but we set the CAUSE_TIME flag
                 * bit even if there is also an external request.
                 */
                now = time(null_mut()) as pg_time_t;
                /* computed in pg_time_t, then converted to int */
                elapsed_secs = now.wrapping_sub(last_checkpoint_time) as c_int;
                if elapsed_secs >= CheckPointTimeout {
                    if !do_checkpoint {
                        chkpt_or_rstpt_timed = true;
                    }
                    do_checkpoint = true;
                    flags |= CHECKPOINT_CAUSE_TIME;
                }

                /*
                 * Do a checkpoint if requested.
                 */
                if do_checkpoint {
                    /* the C's initializer, never read */
                    let mut ckpt_performed: bool = false;
                    let mut do_restartpoint: bool;

                    /* Check if we should perform a checkpoint or a restartpoint. */
                    do_restartpoint = RecoveryInProgress();

                    /*
                     * Atomically fetch the request flags to figure out what kind of a
                     * checkpoint we should perform, and increase the started-counter
                     * to acknowledge that we've started a new checkpoint.
                     */
                    SpinLockAcquire(&raw mut (*CheckpointerShmem).ckpt_lck);
                    flags |= (*CheckpointerShmem).ckpt_flags;
                    (*CheckpointerShmem).ckpt_flags = 0;
                    (*CheckpointerShmem).ckpt_started =
                        (*CheckpointerShmem).ckpt_started.wrapping_add(1);
                    SpinLockRelease(&raw mut (*CheckpointerShmem).ckpt_lck);

                    ConditionVariableBroadcast(&raw mut (*CheckpointerShmem).start_cv);

                    /*
                     * The end-of-recovery checkpoint is a real checkpoint that's
                     * performed while we're still in recovery.
                     */
                    if flags & CHECKPOINT_END_OF_RECOVERY != 0 {
                        do_restartpoint = false;
                    }

                    if chkpt_or_rstpt_timed {
                        /* never read again, as in the C */
                        chkpt_or_rstpt_timed = false;
                        if do_restartpoint {
                            PendingCheckpointerStats.restartpoints_timed =
                                PendingCheckpointerStats.restartpoints_timed.wrapping_add(1);
                        } else {
                            PendingCheckpointerStats.num_timed =
                                PendingCheckpointerStats.num_timed.wrapping_add(1);
                        }
                    }

                    if chkpt_or_rstpt_requested {
                        /* never read again, as in the C */
                        chkpt_or_rstpt_requested = false;
                        if do_restartpoint {
                            PendingCheckpointerStats.restartpoints_requested =
                                PendingCheckpointerStats
                                    .restartpoints_requested
                                    .wrapping_add(1);
                        } else {
                            PendingCheckpointerStats.num_requested =
                                PendingCheckpointerStats.num_requested.wrapping_add(1);
                        }
                    }

                    /*
                     * We will warn if (a) too soon since last checkpoint (whatever
                     * caused it) and (b) somebody set the CHECKPOINT_CAUSE_XLOG flag
                     * since the last checkpoint start.  Note in particular that this
                     * implementation will not generate warnings caused by
                     * CheckPointTimeout < CheckPointWarning.
                     */
                    if !do_restartpoint
                        && (flags & CHECKPOINT_CAUSE_XLOG) != 0
                        && elapsed_secs < CheckPointWarning
                    {
                        ereport!(
                            LOG,
                            errmsg_plural!(
                                "checkpoints are occurring too frequently (%d second apart)",
                                "checkpoints are occurring too frequently (%d seconds apart)",
                                elapsed_secs as c_ulong,
                                elapsed_secs
                            ),
                            errhint!(
                                "Consider increasing the configuration parameter \"%s\".",
                                c"max_wal_size".as_ptr()
                            )
                        );
                    }

                    /*
                     * Initialize checkpointer-private variables used during
                     * checkpoint.
                     */
                    ckpt_active = true;
                    if do_restartpoint {
                        ckpt_start_recptr = GetXLogReplayRecPtr(null_mut());
                    } else {
                        ckpt_start_recptr = GetInsertRecPtr();
                    }
                    ckpt_start_time = now;
                    ckpt_cached_elapsed = 0 as f64;

                    /*
                     * Do the checkpoint.
                     */
                    if !do_restartpoint {
                        ckpt_performed = CreateCheckPoint(flags);
                    } else {
                        ckpt_performed = CreateRestartPoint(flags);
                    }

                    /*
                     * After any checkpoint, free all smgr objects.  Otherwise we
                     * would never do so for dropped relations, as the checkpointer
                     * does not process shared invalidation messages or call
                     * AtEOXact_SMgr().
                     */
                    smgrdestroyall();

                    /*
                     * Indicate checkpoint completion to any waiting backends.
                     */
                    SpinLockAcquire(&raw mut (*CheckpointerShmem).ckpt_lck);
                    (*CheckpointerShmem).ckpt_done = (*CheckpointerShmem).ckpt_started;
                    SpinLockRelease(&raw mut (*CheckpointerShmem).ckpt_lck);

                    ConditionVariableBroadcast(&raw mut (*CheckpointerShmem).done_cv);

                    if !do_restartpoint {
                        /*
                         * Note we record the checkpoint start time not end time as
                         * last_checkpoint_time.  This is so that time-driven
                         * checkpoints happen at a predictable spacing.
                         */
                        last_checkpoint_time = now;

                        if ckpt_performed {
                            PendingCheckpointerStats.num_performed =
                                PendingCheckpointerStats.num_performed.wrapping_add(1);
                        }
                    } else if ckpt_performed {
                        /*
                         * The same as for checkpoint. Please see the
                         * corresponding comment.
                         */
                        last_checkpoint_time = now;

                        PendingCheckpointerStats.restartpoints_performed = PendingCheckpointerStats
                            .restartpoints_performed
                            .wrapping_add(1);
                    } else {
                        /*
                         * We were not able to perform the restartpoint
                         * (checkpoints throw an ERROR in case of error).  Most
                         * likely because we have not received any new checkpoint
                         * WAL records since the last restartpoint. Try again in
                         * 15 s.
                         */
                        /* CheckPointTimeout is converted to pg_time_t */
                        last_checkpoint_time = now
                            .wrapping_sub(CheckPointTimeout as pg_time_t)
                            .wrapping_add(15);
                    }

                    ckpt_active = false;

                    /*
                     * We may have received an interrupt during the checkpoint and the
                     * latch might have been reset (e.g. in CheckpointWriteDelay).
                     */
                    ProcessCheckpointerInterrupts();
                    if read_volatile(&raw const ShutdownXLOGPending) != 0
                        || read_volatile(&raw const ShutdownRequestPending) != 0
                    {
                        break;
                    }
                }

                /*
                 * Disable logical decoding if someone requested it. See comments atop
                 * logicalctl.c.
                 */
                DisableLogicalDecodingIfNecessary();

                /* Check for archive_timeout and switch xlog files if necessary. */
                CheckArchiveTimeout();

                /* Report pending statistics to the cumulative stats system */
                pgstat_report_checkpointer();
                pgstat_report_wal(true);

                /*
                 * If any checkpoint flags have been set, redo the loop to handle the
                 * checkpoint without sleeping.
                 */
                if read_volatile(&raw const (*CheckpointerShmem).ckpt_flags) != 0 {
                    continue;
                }

                /*
                 * Sleep until we are signaled or it's time for another checkpoint or
                 * xlog file switch.
                 */
                now = time(null_mut()) as pg_time_t;
                /* computed in pg_time_t, then converted to int */
                elapsed_secs = now.wrapping_sub(last_checkpoint_time) as c_int;
                if elapsed_secs >= CheckPointTimeout {
                    continue; /* no sleep for us ... */
                }
                cur_timeout = CheckPointTimeout.wrapping_sub(elapsed_secs);
                if XLogArchiveTimeout > 0 && !RecoveryInProgress() {
                    /* computed in pg_time_t, then converted to int */
                    elapsed_secs = now.wrapping_sub(last_xlog_switch_time) as c_int;
                    if elapsed_secs >= XLogArchiveTimeout {
                        continue; /* no sleep for us ... */
                    }
                    cur_timeout = Min(cur_timeout, XLogArchiveTimeout.wrapping_sub(elapsed_secs));
                }

                let _ = WaitLatch(
                    MyLatch,
                    WL_LATCH_SET | WL_TIMEOUT | WL_EXIT_ON_PM_DEATH,
                    /* computed in long */
                    (cur_timeout as c_long).wrapping_mul(1000), /* convert to ms */
                    WAIT_EVENT_CHECKPOINTER_MAIN as uint32,
                );
            }

            /*
             * From here on, elog(ERROR) should end with exit(1), not send control
             * back to the sigsetjmp block above.
             */
            ExitOnAnyError = true;

            if read_volatile(&raw const ShutdownXLOGPending) != 0 {
                /*
                 * Close down the database.
                 *
                 * Since ShutdownXLOG() creates restartpoint or checkpoint, and
                 * updates the statistics, increment the checkpoint request and flush
                 * out pending statistic.
                 */
                PendingCheckpointerStats.num_requested =
                    PendingCheckpointerStats.num_requested.wrapping_add(1);
                ShutdownXLOG(0, 0 as Datum);
                pgstat_report_checkpointer();
                pgstat_report_wal(true);

                /*
                 * Tell postmaster that we're done.
                 */
                SendPostmasterSignal(PMSIGNAL_XLOG_IS_SHUTDOWN);
                write_volatile(&raw mut ShutdownXLOGPending, false as sig_atomic_t);
            }

            /*
             * Wait until we're asked to shut down. By separating the writing of the
             * shutdown checkpoint from checkpointer exiting, checkpointer can perform
             * some should-be-as-late-as-possible work like writing out stats.
             */
            loop {
                /* Clear any already-pending wakeups */
                ResetLatch(MyLatch);

                ProcessCheckpointerInterrupts();

                if read_volatile(&raw const ShutdownRequestPending) != 0 {
                    break;
                }

                let _ = WaitLatch(
                    MyLatch,
                    WL_LATCH_SET | WL_EXIT_ON_PM_DEATH,
                    0,
                    WAIT_EVENT_CHECKPOINTER_SHUTDOWN as uint32,
                );
            }

            /* Normal exit from the checkpointer is here */
            proc_exit(0); /* done */
        },
    );
}

/*
 * Process any new interrupts.
 */
unsafe fn ProcessCheckpointerInterrupts() {
    if read_volatile(&raw const ProcSignalBarrierPending) != 0 {
        ProcessProcSignalBarrier();
    }

    if read_volatile(&raw const ConfigReloadPending) != 0 {
        write_volatile(&raw mut ConfigReloadPending, false as sig_atomic_t);
        ProcessConfigFile(PGC_SIGHUP);

        /*
         * Checkpointer is the last process to shut down, so we ask it to hold
         * the keys for a range of other tasks required most of which have
         * nothing to do with checkpointing at all.
         *
         * For various reasons, some config values can change dynamically so
         * the primary copy of them is held in shared memory to make sure all
         * backends see the same value.  We make Checkpointer responsible for
         * updating the shared memory copy if the parameter setting changes
         * because of SIGHUP.
         */
        UpdateSharedMemoryConfig();
    }

    /* Perform logging of memory contexts of this process */
    if read_volatile(&raw const LogMemoryContextPending) != 0 {
        ProcessLogMemoryContextInterrupt();
    }
}

/*
 * CheckArchiveTimeout -- check for archive_timeout and switch xlog files
 *
 * This will switch to a new WAL file and force an archive file write if
 * meaningful activity is recorded in the current WAL file. This includes most
 * writes, including just a single checkpoint record, but excludes WAL records
 * that were inserted with the XLOG_MARK_UNIMPORTANT flag being set (like
 * snapshots of running transactions).  Such records, depending on
 * configuration, occur on regular intervals and don't contain important
 * information.  This avoids generating archives with a few unimportant
 * records.
 */
unsafe fn CheckArchiveTimeout() {
    pg_func!(CheckArchiveTimeout);
    let now: pg_time_t;
    let last_time: pg_time_t;
    let mut last_switch_lsn: XLogRecPtr = 0; /* uninitialized in the C */

    if XLogArchiveTimeout <= 0 || RecoveryInProgress() {
        return;
    }

    now = time(null_mut()) as pg_time_t;

    /* First we do a quick check using possibly-stale local state. */
    if (now.wrapping_sub(last_xlog_switch_time) as c_int) < XLogArchiveTimeout {
        return;
    }

    /*
     * Update local state ... note that last_xlog_switch_time is the last time
     * a switch was performed *or requested*.
     */
    last_time = GetLastSegSwitchData(&raw mut last_switch_lsn);

    last_xlog_switch_time = Max(last_xlog_switch_time, last_time);

    /* Now we can do the real checks */
    if (now.wrapping_sub(last_xlog_switch_time) as c_int) >= XLogArchiveTimeout {
        /*
         * Switch segment only when "important" WAL has been logged since the
         * last segment switch (last_switch_lsn points to end of segment
         * switch occurred in).
         */
        if GetLastImportantRecPtr() > last_switch_lsn {
            let switchpoint: XLogRecPtr;

            /* mark switch as unimportant, avoids triggering checkpoints */
            switchpoint = RequestXLogSwitch(true);

            /*
             * If the returned pointer points exactly to a segment boundary,
             * assume nothing happened.
             */
            if XLogSegmentOffset(switchpoint, wal_segment_size) != 0 {
                elog!(
                    DEBUG1,
                    "write-ahead log switch forced (\"archive_timeout\"=%d)",
                    XLogArchiveTimeout
                );
            }
        }

        /*
         * Update state in any case, so we don't retry constantly when the
         * system is idle.
         */
        last_xlog_switch_time = now;
    }
}

/*
 * Returns true if a fast checkpoint request is pending.  (Note that this does
 * not check the *current* checkpoint's FAST flag, but whether there is one
 * pending behind it.)
 */
#[allow(clippy::needless_bool)] /* the C's if and return */
unsafe fn FastCheckpointRequested() -> bool {
    let cps: *mut CheckpointerShmemStruct = CheckpointerShmem; /* volatile in the C */

    /*
     * We don't need to acquire the ckpt_lck in this case because we're only
     * looking at a single flag bit.
     */
    if read_volatile(&raw const (*cps).ckpt_flags) & CHECKPOINT_FAST != 0 {
        return true;
    }
    false
}

/*
 * CheckpointWriteDelay -- control rate of checkpoint
 *
 * This function is called after each page write performed by BufferSync().
 * It is responsible for throttling BufferSync()'s write rate to hit
 * checkpoint_completion_target.
 *
 * The checkpoint request flags should be passed in; currently the only one
 * examined is CHECKPOINT_FAST, which disables delays between writes.
 *
 * 'progress' is an estimate of how much of the work has been done, as a
 * fraction between 0.0 meaning none, and 1.0 meaning all done.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckpointWriteDelay(flags: c_int, progress: f64) {
    static mut absorb_counter: c_int = WRITES_PER_ABSORB;

    /* Do nothing if checkpoint is being executed by non-checkpointer process */
    if !AmCheckpointerProcess() {
        return;
    }

    /*
     * Perform the usual duties and take a nap, unless we're behind schedule,
     * in which case we just try to catch up as quickly as possible.
     */
    if (flags & CHECKPOINT_FAST) == 0
        && read_volatile(&raw const ShutdownXLOGPending) == 0
        && read_volatile(&raw const ShutdownRequestPending) == 0
        && !FastCheckpointRequested()
        && IsCheckpointOnSchedule(progress)
    {
        if read_volatile(&raw const ConfigReloadPending) != 0 {
            write_volatile(&raw mut ConfigReloadPending, false as sig_atomic_t);
            ProcessConfigFile(PGC_SIGHUP);
            /* update shmem copies of config variables */
            UpdateSharedMemoryConfig();
        }

        AbsorbSyncRequests();
        absorb_counter = WRITES_PER_ABSORB;

        CheckArchiveTimeout();

        /* Report interim statistics to the cumulative stats system */
        pgstat_report_checkpointer();

        /*
         * This sleep used to be connected to bgwriter_delay, typically 200ms.
         * That resulted in more frequent wakeups if not much work to do.
         * Checkpointer and bgwriter are no longer related so take the Big
         * Sleep.
         */
        WaitLatch(
            MyLatch,
            WL_LATCH_SET | WL_EXIT_ON_PM_DEATH | WL_TIMEOUT,
            100,
            WAIT_EVENT_CHECKPOINT_WRITE_DELAY as uint32,
        );
        ResetLatch(MyLatch);
    } else {
        /* --absorb_counter: absorb_counter is reset before it can wrap */
        absorb_counter = absorb_counter.wrapping_sub(1);
        if absorb_counter <= 0 {
            /*
             * Absorb pending fsync requests after each WRITES_PER_ABSORB write
             * operations even when we don't sleep, to prevent overflow of the
             * fsync request queue.
             */
            AbsorbSyncRequests();
            absorb_counter = WRITES_PER_ABSORB;
        }
    }

    /* Check for barrier events. */
    if read_volatile(&raw const ProcSignalBarrierPending) != 0 {
        ProcessProcSignalBarrier();
    }
}

/*
 * IsCheckpointOnSchedule -- are we on schedule to finish this checkpoint
 *		 (or restartpoint) in time?
 *
 * Compares the current progress against the time/segments elapsed since last
 * checkpoint, and returns true if the progress we've made this far is greater
 * than the elapsed time/segments.
 */
unsafe fn IsCheckpointOnSchedule(mut progress: f64) -> bool {
    let recptr: XLogRecPtr;
    let mut now: timeval = core::mem::zeroed(); /* uninitialized in the C */
    let elapsed_xlogs: f64;
    let elapsed_time: f64;

    Assert!(ckpt_active);

    /* Scale progress according to checkpoint_completion_target. */
    progress *= CheckPointCompletionTarget;

    /*
     * Check against the cached value first. Only do the more expensive
     * calculations once we reach the target previously calculated. Since
     * neither time or WAL insert pointer moves backwards, a freshly
     * calculated value can only be greater than or equal to the cached value.
     */
    if progress < ckpt_cached_elapsed {
        return false;
    }

    /*
     * Check progress against WAL segments written and CheckPointSegments.
     *
     * We compare the current WAL insert location against the location
     * computed before calling CreateCheckPoint. The code in XLogInsert that
     * actually triggers a checkpoint when CheckPointSegments is exceeded
     * compares against RedoRecPtr, so this is not completely accurate.
     * However, it's good enough for our purposes, we're only calculating an
     * estimate anyway.
     *
     * During recovery, we compare last replayed WAL record's location with
     * the location computed before calling CreateRestartPoint. That maintains
     * the same pacing as we have during checkpoints in normal operation, but
     * we might exceed max_wal_size by a fair amount. That's because there can
     * be a large gap between a checkpoint's redo-pointer and the checkpoint
     * record itself, and we only start the restartpoint after we've seen the
     * checkpoint record. (The gap is typically up to CheckPointSegments *
     * checkpoint_completion_target where checkpoint_completion_target is the
     * value that was in effect when the WAL was generated).
     */
    if RecoveryInProgress() {
        recptr = GetXLogReplayRecPtr(null_mut());
    } else {
        recptr = GetInsertRecPtr();
    }
    /* the uint64 difference to double, then int wal_segment_size and
     * CheckPointSegments each converted to double */
    elapsed_xlogs = (((recptr.wrapping_sub(ckpt_start_recptr)) as f64) / wal_segment_size as f64)
        / CheckPointSegments as f64;

    if progress < elapsed_xlogs {
        ckpt_cached_elapsed = elapsed_xlogs;
        return false;
    }

    /*
     * Check progress against time elapsed and checkpoint_timeout.
     */
    gettimeofday(&raw mut now, null_mut());
    /* the pg_time_t difference to double; tv_usec (int or long) to double
     * for the division; int CheckPointTimeout to double */
    elapsed_time = (((now.tv_sec as pg_time_t).wrapping_sub(ckpt_start_time)) as f64
        + now.tv_usec as f64 / 1000000.0)
        / CheckPointTimeout as f64;

    if progress < elapsed_time {
        ckpt_cached_elapsed = elapsed_time;
        return false;
    }

    /* It looks like we're on schedule. */
    true
}

/* --------------------------------
 *		signal handler routines
 * --------------------------------
 */

/* SIGINT: set flag to trigger writing of shutdown checkpoint */
unsafe extern "C" fn ReqShutdownXLOG(
    _postgres_signal_arg: c_int,
    _pg_siginfo: *const pg_signal_info,
) {
    write_volatile(&raw mut ShutdownXLOGPending, true as sig_atomic_t);
    SetLatch(MyLatch);
}

/* --------------------------------
 *		communication with backends
 * --------------------------------
 */

/*
 * CheckpointerShmemRequest
 *		Register shared memory space needed for checkpointer
 */
unsafe extern "C" fn CheckpointerShmemRequest(_arg: *mut c_void) {
    let mut size: Size;

    /*
     * The size of the requests[] array is arbitrarily set equal to NBuffers.
     * But there is a cap of MAX_CHECKPOINT_REQUESTS to prevent accumulating
     * too many checkpoint requests in the ring buffer.
     */
    size = offset_of!(CheckpointerShmemStruct, requests);
    size = add_size(
        size,
        /* the int Min() converted to Size */
        mul_size(
            Min(NBuffers, MAX_CHECKPOINT_REQUESTS) as Size,
            size_of::<CheckpointerRequest>(),
        ),
    );
    /* the Size is converted to the field's ssize_t */
    ShmemRequestStruct!(
        name: c"Checkpointer Data".as_ptr(),
        size: size as isize,
        ptr: (&raw mut CheckpointerShmem).cast::<*mut c_void>(),
    );
}

/*
 * CheckpointerShmemInit
 *		Initialize checkpointer-related shared memory
 */
unsafe extern "C" fn CheckpointerShmemInit(_arg: *mut c_void) {
    SpinLockInit(&raw mut (*CheckpointerShmem).ckpt_lck);
    (*CheckpointerShmem).max_requests = Min(NBuffers, MAX_CHECKPOINT_REQUESTS);
    (*CheckpointerShmem).tail = 0;
    (*CheckpointerShmem).head = (*CheckpointerShmem).tail;
    ConditionVariableInit(&raw mut (*CheckpointerShmem).start_cv);
    ConditionVariableInit(&raw mut (*CheckpointerShmem).done_cv);
}

/*
 * ExecCheckpoint
 *		Primary entry point for manual CHECKPOINT commands
 *
 * This is mainly a wrapper for RequestCheckpoint().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecCheckpoint(pstate: *mut ParseState, stmt: *mut CheckPointStmt) {
    pg_func!(ExecCheckpoint);
    let mut fast: bool = true;
    let mut unlogged: bool = false;

    foreach_ptr!(DefElem, opt, opt__state, (*stmt).options, {
        if strcmp((*opt).defname, c"mode".as_ptr()) == 0 {
            let mode: *mut c_char = defGetString(opt);

            if strcmp(mode, c"spread".as_ptr()) == 0 {
                fast = false;
            } else if strcmp(mode, c"fast".as_ptr()) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!(
                        "unrecognized value for %s option \"%s\": \"%s\"",
                        c"CHECKPOINT".as_ptr(),
                        c"mode".as_ptr(),
                        mode
                    ),
                    parser_errposition(pstate, (*opt).location)
                );
            }
        } else if strcmp((*opt).defname, c"flush_unlogged".as_ptr()) == 0 {
            unlogged = defGetBoolean(opt);
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "unrecognized %s option \"%s\"",
                    c"CHECKPOINT".as_ptr(),
                    (*opt).defname
                ),
                parser_errposition(pstate, (*opt).location)
            );
        }
    });

    if !has_privs_of_role(GetUserId(), ROLE_PG_CHECKPOINT as Oid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            /* translator: %s is name of an SQL command (e.g., CHECKPOINT) */
            errmsg!(
                "permission denied to execute %s command",
                c"CHECKPOINT".as_ptr()
            ),
            errdetail!(
                "Only roles with privileges of the \"%s\" role may execute this command.",
                c"pg_checkpoint".as_ptr()
            )
        );
    }

    RequestCheckpoint(
        CHECKPOINT_WAIT
            | (if fast { CHECKPOINT_FAST } else { 0 })
            | (if unlogged {
                CHECKPOINT_FLUSH_UNLOGGED
            } else {
                0
            })
            | (if RecoveryInProgress() {
                0
            } else {
                CHECKPOINT_FORCE
            }),
    );
}

/*
 * RequestCheckpoint
 *		Called in backend processes to request a checkpoint
 *
 * flags is a bitwise OR of the following:
 *	CHECKPOINT_IS_SHUTDOWN: checkpoint is for database shutdown.
 *	CHECKPOINT_END_OF_RECOVERY: checkpoint is for end of WAL recovery.
 *	CHECKPOINT_FAST: finish the checkpoint ASAP,
 *		ignoring checkpoint_completion_target parameter.
 *	CHECKPOINT_FORCE: force a checkpoint even if no XLOG activity has occurred
 *		since the last one (implied by CHECKPOINT_IS_SHUTDOWN or
 *		CHECKPOINT_END_OF_RECOVERY, and the CHECKPOINT command).
 *	CHECKPOINT_WAIT: wait for completion before returning (otherwise,
 *		just signal checkpointer to do it, and return).
 *	CHECKPOINT_CAUSE_XLOG: checkpoint is requested due to xlog filling.
 *		(This affects logging, and in particular enables CheckPointWarning.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RequestCheckpoint(flags: c_int) {
    pg_func!(RequestCheckpoint);
    let mut ntries: c_int;
    let old_failed: c_int;
    let old_started: c_int;

    /*
     * If in a standalone backend, just do it ourselves.
     */
    if !IsPostmasterEnvironment {
        /*
         * There's no point in doing slow checkpoints in a standalone backend,
         * because there's no other backends the checkpoint could disrupt.
         */
        CreateCheckPoint(flags | CHECKPOINT_FAST);

        /* Free all smgr objects, as CheckpointerMain() normally would. */
        smgrdestroyall();

        return;
    }

    /*
     * Atomically set the request flags, and take a snapshot of the counters.
     * When we see ckpt_started > old_started, we know the flags we set here
     * have been seen by checkpointer.
     *
     * Note that we OR the flags with any existing flags, to avoid overriding
     * a "stronger" request by another backend.  The flag senses must be
     * chosen to make this work!
     */
    SpinLockAcquire(&raw mut (*CheckpointerShmem).ckpt_lck);

    old_failed = (*CheckpointerShmem).ckpt_failed;
    old_started = (*CheckpointerShmem).ckpt_started;
    (*CheckpointerShmem).ckpt_flags |= flags | CHECKPOINT_REQUESTED;

    SpinLockRelease(&raw mut (*CheckpointerShmem).ckpt_lck);

    /*
     * Set checkpointer's latch to request checkpoint.  It's possible that the
     * checkpointer hasn't started yet, so we will retry a few times if
     * needed.  (Actually, more than a few times, since on slow or overloaded
     * buildfarm machines, it's been observed that the checkpointer can take
     * several seconds to start.)  However, if not told to wait for the
     * checkpoint to occur, we consider failure to set the latch to be
     * nonfatal and merely LOG it.  The checkpointer should see the request
     * when it does start, with or without the SetLatch().
     */
    const MAX_SIGNAL_TRIES: c_int = 600; /* max wait 60.0 sec */
    ntries = 0;
    loop {
        let procglobal: *mut PROC_HDR = ProcGlobal; /* volatile in the C */
        let checkpointerProc: ProcNumber = read_volatile(&raw const (*procglobal).checkpointerProc);

        if checkpointerProc == INVALID_PROC_NUMBER {
            if ntries >= MAX_SIGNAL_TRIES || (flags & CHECKPOINT_WAIT) == 0 {
                elog!(
                    if (flags & CHECKPOINT_WAIT) != 0 {
                        ERROR
                    } else {
                        LOG
                    },
                    "could not notify checkpoint: checkpointer is not running"
                );
                break;
            }
        } else {
            SetLatch(&raw mut (*GetPGProcByNumber(checkpointerProc)).procLatch);
            /* notified successfully */
            break;
        }

        CHECK_FOR_INTERRUPTS();
        pg_usleep(100000 as c_long); /* wait 0.1 sec, then retry */
        /* ntries is bounded by MAX_SIGNAL_TRIES when flags has
         * CHECKPOINT_WAIT, and the loop ends at once without it */
        ntries += 1;
    }

    /*
     * If requested, wait for completion.  We detect completion according to
     * the algorithm given above.
     */
    if flags & CHECKPOINT_WAIT != 0 {
        let mut new_started: c_int;
        let mut new_failed: c_int;

        /* Wait for a new checkpoint to start. */
        ConditionVariablePrepareToSleep(&raw mut (*CheckpointerShmem).start_cv);
        loop {
            SpinLockAcquire(&raw mut (*CheckpointerShmem).ckpt_lck);
            new_started = (*CheckpointerShmem).ckpt_started;
            SpinLockRelease(&raw mut (*CheckpointerShmem).ckpt_lck);

            if new_started != old_started {
                break;
            }

            ConditionVariableSleep(
                &raw mut (*CheckpointerShmem).start_cv,
                WAIT_EVENT_CHECKPOINT_START as uint32,
            );
        }
        ConditionVariableCancelSleep();

        /*
         * We are waiting for ckpt_done >= new_started, in a modulo sense.
         */
        ConditionVariablePrepareToSleep(&raw mut (*CheckpointerShmem).done_cv);
        loop {
            let new_done: c_int;

            SpinLockAcquire(&raw mut (*CheckpointerShmem).ckpt_lck);
            new_done = (*CheckpointerShmem).ckpt_done;
            new_failed = (*CheckpointerShmem).ckpt_failed;
            SpinLockRelease(&raw mut (*CheckpointerShmem).ckpt_lck);

            if new_done.wrapping_sub(new_started) >= 0 {
                break;
            }

            ConditionVariableSleep(
                &raw mut (*CheckpointerShmem).done_cv,
                WAIT_EVENT_CHECKPOINT_DONE as uint32,
            );
        }
        ConditionVariableCancelSleep();

        if new_failed != old_failed {
            ereport!(
                ERROR,
                errmsg!("checkpoint request failed"),
                errhint!("Consult recent messages in the server log for details.")
            );
        }
    }
}

/*
 * ForwardSyncRequest
 *		Forward a file-fsync request from a backend to the checkpointer
 *
 * Whenever a backend is compelled to write directly to a relation
 * (which should be seldom, if the background writer is getting its job done),
 * the backend calls this routine to pass over knowledge that the relation
 * is dirty and must be fsync'd before next checkpoint.  We also use this
 * opportunity to count such writes for statistical purposes.
 *
 * To avoid holding the lock for longer than necessary, we normally write
 * to the requests[] queue without checking for duplicates.  The checkpointer
 * will have to eliminate dups internally anyway.  However, if we discover
 * that the queue is full, we make a pass over the entire queue to compact
 * it.  This is somewhat expensive, but the alternative is for the backend
 * to perform its own fsync, which is far more expensive in practice.  It
 * is theoretically possible a backend fsync might still be necessary, if
 * the queue is full and contains no duplicate entries.  In that case, we
 * let the backend know by returning false.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ForwardSyncRequest(ftag: *const FileTag, type_: SyncRequestType) -> bool {
    pg_func!(ForwardSyncRequest);
    let request: *mut CheckpointerRequest;
    let too_full: bool;
    let insert_pos: c_int;

    if !IsUnderPostmaster {
        return false; /* probably shouldn't even get here */
    }

    if AmCheckpointerProcess() {
        elog!(
            ERROR,
            "ForwardSyncRequest must not be called in checkpointer"
        );
    }

    LWLockAcquire(CheckpointerCommLock(), LW_EXCLUSIVE);

    /*
     * If the checkpointer isn't running or the request queue is full, the
     * backend will have to perform its own fsync request.  But before forcing
     * that to happen, we can try to compact the request queue.
     */
    if (*CheckpointerShmem).checkpointer_pid == 0
        || ((*CheckpointerShmem).num_requests >= (*CheckpointerShmem).max_requests
            && !CompactCheckpointerRequestQueue())
    {
        LWLockRelease(CheckpointerCommLock());
        return false;
    }

    /* OK, insert request */
    insert_pos = (*CheckpointerShmem).tail;
    request = requests_at(insert_pos);
    (*request).ftag = *ftag;
    (*request).type_ = type_;

    /* the ring's positions and count are in shared memory: wrapped, as the
     * C's int arithmetic does (-fwrapv) */
    (*CheckpointerShmem).tail =
        (*CheckpointerShmem).tail.wrapping_add(1) % (*CheckpointerShmem).max_requests;
    (*CheckpointerShmem).num_requests = (*CheckpointerShmem).num_requests.wrapping_add(1);

    /* If queue is more than half full, nudge the checkpointer to empty it */
    too_full = (*CheckpointerShmem).num_requests >= (*CheckpointerShmem).max_requests / 2;

    LWLockRelease(CheckpointerCommLock());

    /* ... but not till after we release the lock */
    if too_full {
        let procglobal: *mut PROC_HDR = ProcGlobal; /* volatile in the C */
        let checkpointerProc: ProcNumber = read_volatile(&raw const (*procglobal).checkpointerProc);

        if checkpointerProc != INVALID_PROC_NUMBER {
            SetLatch(&raw mut (*GetPGProcByNumber(checkpointerProc)).procLatch);
        }
    }

    true
}

/*
 * CompactCheckpointerRequestQueue
 *		Remove duplicates from the request queue to avoid backend fsyncs.
 *		Returns "true" if any entries were removed.
 *
 * Although a full fsync request queue is not common, it can lead to severe
 * performance problems when it does happen.  So far, this situation has
 * only been observed to occur when the system is under heavy write load,
 * and especially during the "sync" phase of a checkpoint.  Without this
 * logic, each backend begins doing an fsync for every block written, which
 * gets very expensive and can slow down the whole system.
 *
 * Trying to do this every time the queue is full could lose if there
 * aren't any removable entries.  But that should be vanishingly rare in
 * practice: there's one queue entry per shared buffer.
 */
unsafe fn CompactCheckpointerRequestQueue() -> bool {
    pg_func!(CompactCheckpointerRequestQueue);

    #[repr(C)]
    struct CheckpointerSlotMapping {
        request: CheckpointerRequest,
        ring_idx: c_int,
    }

    /* the layout of the C's struct (checked against the C with offsetof) */
    const _: () = assert!(size_of::<CheckpointerSlotMapping>() == 40);
    const _: () = assert!(offset_of!(CheckpointerSlotMapping, request) == 0);
    const _: () = assert!(offset_of!(CheckpointerSlotMapping, ring_idx) == 32);

    let mut n: c_int;
    let mut num_skipped: c_int = 0;
    let head: c_int;
    let max_requests: c_int;
    let num_requests: c_int;
    let mut read_idx: c_int;
    let mut write_idx: c_int;
    let mut ctl: HASHCTL = core::mem::zeroed(); /* uninitialized in the C */
    let htab: *mut HTAB;
    let skip_slot: *mut bool;

    /* must hold CheckpointerCommLock in exclusive mode */
    Assert!(LWLockHeldByMe(CheckpointerCommLock()));

    /* Avoid memory allocations in a critical section. */
    if read_volatile(&raw const CritSectionCount) > 0 {
        return false;
    }

    max_requests = (*CheckpointerShmem).max_requests;
    num_requests = (*CheckpointerShmem).num_requests;

    /* Initialize skip_slot array */
    /* the int converted to Size */
    skip_slot = palloc0_array::<bool>(max_requests as Size);

    head = (*CheckpointerShmem).head;

    /* Initialize temporary hash table */
    ctl.keysize = size_of::<CheckpointerRequest>();
    ctl.entrysize = size_of::<CheckpointerSlotMapping>();
    ctl.hcxt = CurrentMemoryContext;

    htab = hash_create(
        c"CompactCheckpointerRequestQueue".as_ptr(),
        /* the int converted to int64 */
        (*CheckpointerShmem).num_requests as int64,
        &raw mut ctl,
        HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
    );

    /*
     * The basic idea here is that a request can be skipped if it's followed
     * by a later, identical request.  It might seem more sensible to work
     * backwards from the end of the queue and check whether a request is
     * *preceded* by an earlier, identical request, in the hopes of doing less
     * copying.  But that might change the semantics, if there's an
     * intervening SYNC_FORGET_REQUEST or SYNC_FILTER_REQUEST, so we do it
     * this way.  It would be possible to be even smarter if we made the code
     * below understand the specific semantics of such requests (it could blow
     * away preceding entries that would end up being canceled anyhow), but
     * it's not clear that the extra complexity would buy us anything.
     */
    read_idx = head;
    n = 0;
    while n < num_requests {
        let request: *mut CheckpointerRequest;
        let slotmap: *mut CheckpointerSlotMapping;
        let mut found: bool = false; /* uninitialized in the C */

        /*
         * We use the request struct directly as a hashtable key.  This
         * assumes that any padding bytes in the structs are consistently the
         * same, which should be okay because we zeroed them in
         * CheckpointerShmemInit.  Note also that RelFileLocator had better
         * contain no pad bytes.
         */
        request = requests_at(read_idx);
        slotmap = hash_search(htab, request.cast::<c_void>(), HASH_ENTER, &raw mut found)
            .cast::<CheckpointerSlotMapping>();
        if found {
            /* Duplicate, so mark the previous occurrence as skippable */
            *skip_slot.offset((*slotmap).ring_idx as isize) = true;
            /* num_skipped is below num_requests */
            num_skipped += 1;
        }
        /* Remember slot containing latest occurrence of this request value */
        (*slotmap).ring_idx = read_idx;

        /* Move to the next request in the ring buffer */
        read_idx = read_idx.wrapping_add(1) % max_requests;
        n += 1;
    }

    /* Done with the hash table. */
    hash_destroy(htab);

    /* If no duplicates, we're out of luck. */
    if num_skipped == 0 {
        pfree(skip_slot.cast::<c_void>());
        return false;
    }

    /* We found some duplicates; remove them. */
    write_idx = head;
    read_idx = write_idx;
    n = 0;
    while n < num_requests {
        /* If this slot is NOT skipped, keep it */
        if !*skip_slot.offset(read_idx as isize) {
            /* If the read and write positions are different, copy the request */
            if write_idx != read_idx {
                /* CheckpointerShmem->requests[write_idx] = CheckpointerShmem->requests[read_idx]; */
                copy_nonoverlapping(requests_at(read_idx), requests_at(write_idx), 1);
            }

            /* Advance the write position */
            write_idx = write_idx.wrapping_add(1) % max_requests;
        }

        read_idx = read_idx.wrapping_add(1) % max_requests;
        n += 1;
    }

    /*
     * Update ring buffer state: head remains the same, tail moves, count
     * decreases
     */
    (*CheckpointerShmem).tail = write_idx;
    (*CheckpointerShmem).num_requests = (*CheckpointerShmem).num_requests.wrapping_sub(num_skipped);

    ereport!(
        DEBUG1,
        errmsg_internal!(
            "compacted fsync request queue from %d entries to %d entries",
            num_requests,
            (*CheckpointerShmem).num_requests
        )
    );

    /* Cleanup. */
    pfree(skip_slot.cast::<c_void>());
    true
}

/*
 * AbsorbSyncRequests
 *		Retrieve queued sync requests and pass them to sync mechanism.
 *
 * This is exported because it must be called during CreateCheckPoint;
 * we have to be sure we have accepted all pending requests just before
 * we start fsync'ing.  Since CreateCheckPoint sometimes runs in
 * non-checkpointer processes, do nothing if not checkpointer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AbsorbSyncRequests() {
    let mut requests: *mut CheckpointerRequest = null_mut();
    let mut request: *mut CheckpointerRequest;
    let mut n: c_int;
    let mut i: c_int;
    let mut loop_: bool;

    if !AmCheckpointerProcess() {
        return;
    }

    loop {
        LWLockAcquire(CheckpointerCommLock(), LW_EXCLUSIVE);

        /*---
         * We try to avoid holding the lock for a long time by:
         * 1. Copying the request array and processing the requests after
         *    releasing the lock;
         * 2. Processing not the whole queue, but only batches of
         *    CKPT_REQ_BATCH_SIZE at once.
         *
         * Once we have cleared the requests from shared memory, we must
         * PANIC if we then fail to absorb them (e.g., because our hashtable
         * runs out of memory).  This is because the system cannot run safely
         * if we are unable to fsync what we have been told to fsync.
         * Fortunately, the hashtable is so small that the problem is quite
         * unlikely to arise in practice.
         *
         * Note: The maximum possible size of a ring buffer is
         * MAX_CHECKPOINT_REQUESTS entries, which fit into a maximum palloc
         * allocation size of 1Gb.  Our maximum batch size,
         * CKPT_REQ_BATCH_SIZE, is even smaller.
         */
        n = Min((*CheckpointerShmem).num_requests, CKPT_REQ_BATCH_SIZE);
        if n > 0 {
            if requests.is_null() {
                /* n * sizeof(CheckpointerRequest): the int converted to size_t;
                 * n is at most CKPT_REQ_BATCH_SIZE */
                requests = palloc(n as usize * size_of::<CheckpointerRequest>())
                    .cast::<CheckpointerRequest>();
            }

            i = 0;
            while i < n {
                /* requests[i] = CheckpointerShmem->requests[CheckpointerShmem->head]; */
                copy_nonoverlapping(
                    requests_at((*CheckpointerShmem).head),
                    requests.offset(i as isize),
                    1,
                );
                (*CheckpointerShmem).head =
                    (*CheckpointerShmem).head.wrapping_add(1) % (*CheckpointerShmem).max_requests;
                i += 1;
            }

            (*CheckpointerShmem).num_requests = (*CheckpointerShmem).num_requests.wrapping_sub(n);
        }

        START_CRIT_SECTION();

        /* Are there any requests in the queue? If so, keep going. */
        loop_ = (*CheckpointerShmem).num_requests != 0;

        LWLockRelease(CheckpointerCommLock());

        request = requests;
        while n > 0 {
            RememberSyncRequest(&raw const (*request).ftag, (*request).type_);
            request = request.offset(1);
            n -= 1;
        }

        END_CRIT_SECTION();

        if !loop_ {
            break;
        }
    }

    if !requests.is_null() {
        pfree(requests.cast::<c_void>());
    }
}

/*
 * Update any shared memory configurations based on config parameters
 */
unsafe fn UpdateSharedMemoryConfig() {
    pg_func!(UpdateSharedMemoryConfig);

    /* update global shmem state for sync rep */
    SyncRepUpdateSyncStandbysDefined();

    /*
     * If full_page_writes has been changed by SIGHUP, we update it in shared
     * memory and write an XLOG_FPW_CHANGE record.
     */
    UpdateFullPageWrites();

    elog!(
        DEBUG2,
        "checkpointer updated shared memory configuration values"
    );
}

/*
 * FirstCallSinceLastCheckpoint allows a process to take an action once
 * per checkpoint cycle by asynchronously checking for checkpoint completion.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FirstCallSinceLastCheckpoint() -> bool {
    static mut ckpt_done: c_int = 0;
    let new_done: c_int;
    let mut FirstCall: bool = false;

    SpinLockAcquire(&raw mut (*CheckpointerShmem).ckpt_lck);
    new_done = (*CheckpointerShmem).ckpt_done;
    SpinLockRelease(&raw mut (*CheckpointerShmem).ckpt_lck);

    if new_done != ckpt_done {
        FirstCall = true;
    }

    ckpt_done = new_done;

    FirstCall
}

/*
 * Wake up the checkpointer process.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WakeupCheckpointer() {
    let procglobal: *mut PROC_HDR = ProcGlobal; /* volatile in the C */
    let checkpointerProc: ProcNumber = read_volatile(&raw const (*procglobal).checkpointerProc);

    if checkpointerProc != INVALID_PROC_NUMBER {
        SetLatch(&raw mut (*GetPGProcByNumber(checkpointerProc)).procLatch);
    }
}
