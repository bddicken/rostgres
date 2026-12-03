/*-------------------------------------------------------------------------
 *
 * walsummarizer.rs
 *
 * Background process to perform WAL summarization, if it is enabled.
 * It continuously scans the write-ahead log and periodically emits a
 * summary file which indicates which blocks in which relation forks
 * were modified by WAL records in the LSN range covered by the summary
 * file. See walsummary.c and blkreftable.c for more details on the
 * naming and contents of WAL summary files.
 *
 * If configured to do, this background process will also remove WAL
 * summary files when the file timestamp is older than a configurable
 * threshold (but only if the WAL has been removed first).
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/postmaster/walsummarizer.rs
 *
 * Ported from walsummarizer.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * ShutdownRequestPending and ConfigReloadPending (interrupt.c),
 * ProcSignalBarrierPending and LogMemoryContextPending (globals.c) are
 * volatile sig_atomic_t in the C: every access is a read_volatile or a
 * write_volatile.
 *
 * The sigsetjmp() block of WalSummarizerMain is sigsetjmp_block()
 * (port/RULES.md, section 7); see the comment there on switch_lsn,
 * num_descendant_tlis and descendant_tlis, which the C carries across
 * passes without `volatile`.
 *
 * The C pastes XLOGDIR into two formats; they are written out in full and
 * checked against XLOGDIR below.  LSN_FORMAT_ARGS(lsn) is written out as its
 * two arguments, `(uint32) (lsn >> 32)` and `(uint32) lsn`.
 */

use core::ffi::*;
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::{null_mut, read_volatile, write_volatile};

use pg_sys::libc::{ENOENT, errno, memcpy};
use pg_sys::*;

pg_check_decl!(WalSummarizerMain(_, _));
pg_check_decl!(GetWalSummarizerState(_, _, _, _));
pg_check_decl!(GetOldestUnsummarizedLSN(_, _));
pg_check_decl!(WakeupWalSummarizer());
pg_check_decl!(WaitForWalSummarization(_));

/* the XLOGDIR pasted into the formats below */
const _: () = assert!(matches!(XLOGDIR.to_bytes(), b"pg_wal"));

/*
 * Data in shared memory related to WAL summarization.
 */
#[repr(C)]
struct WalSummarizerData {
    /*
     * These fields are protected by WALSummarizerLock.
     *
     * Until we've discovered what summary files already exist on disk and
     * stored that information in shared memory, initialized is false and the
     * other fields here contain no meaningful information. After that has
     * been done, initialized is true.
     *
     * summarized_tli and summarized_lsn indicate the last LSN and TLI at
     * which the next summary file will start. Normally, these are the LSN and
     * TLI at which the last file ended; in such case, lsn_is_exact is true.
     * If, however, the LSN is just an approximation, then lsn_is_exact is
     * false. This can happen if, for example, there are no existing WAL
     * summary files at startup. In that case, we have to derive the position
     * at which to start summarizing from the WAL files that exist on disk,
     * and so the LSN might point to the start of the next file even though
     * that might happen to be in the middle of a WAL record.
     *
     * summarizer_pgprocno is the proc number of the summarizer process, if
     * one is running, or else INVALID_PROC_NUMBER.
     *
     * pending_lsn is used by the summarizer to advertise the ending LSN of a
     * record it has recently read. It shouldn't ever be less than
     * summarized_lsn, but might be greater, because the summarizer buffers
     * data for a range of LSNs in memory before writing out a new file.
     */
    initialized: bool,
    summarized_tli: TimeLineID,
    summarized_lsn: XLogRecPtr,
    lsn_is_exact: bool,
    summarizer_pgprocno: ProcNumber,
    pending_lsn: XLogRecPtr,

    /*
     * This field handles its own synchronization.
     */
    summary_file_cv: ConditionVariable,
}

/* the layout of the C's struct (checked against the C with offsetof) */
const _: () = assert!(size_of::<WalSummarizerData>() == 48);
const _: () = assert!(offset_of!(WalSummarizerData, initialized) == 0);
const _: () = assert!(offset_of!(WalSummarizerData, summarized_tli) == 4);
const _: () = assert!(offset_of!(WalSummarizerData, summarized_lsn) == 8);
const _: () = assert!(offset_of!(WalSummarizerData, lsn_is_exact) == 16);
const _: () = assert!(offset_of!(WalSummarizerData, summarizer_pgprocno) == 20);
const _: () = assert!(offset_of!(WalSummarizerData, pending_lsn) == 24);
const _: () = assert!(offset_of!(WalSummarizerData, summary_file_cv) == 32);

/*
 * Private data for our xlogreader's page read callback.
 */
#[repr(C)]
struct SummarizerReadLocalXLogPrivate {
    tli: TimeLineID,
    historic: bool,
    read_upto: XLogRecPtr,
    end_of_wal: bool,
    num_descendant_tlis: c_int,
    descendant_tlis: *mut TimeLineID,
}

/* the layout of the C's struct (checked against the C with offsetof) */
const _: () = assert!(size_of::<SummarizerReadLocalXLogPrivate>() == 32);
const _: () = assert!(offset_of!(SummarizerReadLocalXLogPrivate, tli) == 0);
const _: () = assert!(offset_of!(SummarizerReadLocalXLogPrivate, historic) == 4);
const _: () = assert!(offset_of!(SummarizerReadLocalXLogPrivate, read_upto) == 8);
const _: () = assert!(offset_of!(SummarizerReadLocalXLogPrivate, end_of_wal) == 16);
const _: () = assert!(offset_of!(SummarizerReadLocalXLogPrivate, num_descendant_tlis) == 20);
const _: () = assert!(offset_of!(SummarizerReadLocalXLogPrivate, descendant_tlis) == 24);

/* Pointer to shared memory state. */
static mut WalSummarizerCtl: *mut WalSummarizerData = null_mut();

/*
 * static void WalSummarizerShmemRequest(void *arg);
 * static void WalSummarizerShmemInit(void *arg);
 */

#[unsafe(no_mangle)]
pub static WalSummarizerShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(WalSummarizerShmemRequest),
    init_fn: Some(WalSummarizerShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* WalSummarizerShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::WalSummarizerShmemCallbacks,
            &raw const WalSummarizerShmemCallbacks,
        ];
    }
};

/*
 * When we reach end of WAL and need to read more, we sleep for a number of
 * milliseconds that is an integer multiple of MS_PER_SLEEP_QUANTUM. This is
 * the multiplier. It should vary between 1 and MAX_SLEEP_QUANTA, depending
 * on system activity. See summarizer_wait_for_wal() for how we adjust this.
 */
static mut sleep_quanta: c_long = 1;

/*
 * The sleep time will always be a multiple of 200ms and will not exceed
 * thirty seconds (150 * 200 = 30 * 1000). Note that the timeout here needs
 * to be substantially less than the maximum amount of time for which an
 * incremental backup will wait for this process to catch up. Otherwise, an
 * incremental backup might time out on an idle system just because we sleep
 * for too long.
 */
const MAX_SLEEP_QUANTA: c_int = 150;
const MS_PER_SLEEP_QUANTUM: c_int = 200;

/*
 * This is a count of the number of pages of WAL that we've read since the
 * last time we waited for more WAL to appear.
 */
static mut pages_read_since_last_sleep: c_long = 0;

/*
 * Most recent RedoRecPtr value observed by MaybeRemoveOldWalSummaries.
 */
static mut redo_pointer_at_last_summary_removal: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;

/*
 * GUC parameters
 */
#[unsafe(no_mangle)]
pub static mut summarize_wal: bool = false;
#[unsafe(no_mangle)]
pub static mut wal_summary_keep_time: c_int = 10 * HOURS_PER_DAY * MINS_PER_HOUR;

/* the GUC variables have the types postmaster/walsummarizer.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut bool; 2] = [&raw mut pg_sys::summarize_wal, &raw mut summarize_wal];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::wal_summary_keep_time,
            &raw mut wal_summary_keep_time,
        ];
    }
};

/*
 * static void WalSummarizerShutdown(int code, Datum arg);
 * static XLogRecPtr GetLatestLSN(TimeLineID *tli);
 * static XLogRecPtr WalSummarizerSwitchPoint(TimeLineID current_tli, List *tles,
 *                                            int *num_descendant_tlis,
 *                                            TimeLineID **descendant_tlis);
 * static void ProcessWalSummarizerInterrupts(void);
 * static XLogRecPtr SummarizeWAL(TimeLineID tli, XLogRecPtr start_lsn,
 *                                bool exact, XLogRecPtr switch_lsn,
 *                                XLogRecPtr maximum_lsn,
 *                                int num_descendant_tlis, TimeLineID *descendant_tlis);
 * static void SummarizeDbaseRecord(XLogReaderState *xlogreader,
 *                                  BlockRefTable *brtab);
 * static void SummarizeSmgrRecord(XLogReaderState *xlogreader,
 *                                 BlockRefTable *brtab);
 * static void SummarizeXactRecord(XLogReaderState *xlogreader,
 *                                 BlockRefTable *brtab);
 * static bool SummarizeXlogRecord(XLogReaderState *xlogreader,
 *                                 bool *new_fast_forward);
 * static void summarizer_wal_segment_open(XLogReaderState *state,
 *                                         XLogSegNo nextSegNo,
 *                                         TimeLineID *tli_p);
 * static int summarizer_read_local_xlog_page(XLogReaderState *state,
 *                                            XLogRecPtr targetPagePtr,
 *                                            int reqLen,
 *                                            XLogRecPtr targetRecPtr,
 *                                            char *cur_page);
 * static void summarizer_wait_for_wal(void);
 * static void MaybeRemoveOldWalSummaries(void);
 */

/*
 * Register shared memory space needed by this module.
 */
unsafe extern "C" fn WalSummarizerShmemRequest(_arg: *mut c_void) {
    /* the size_t is converted to the field's ssize_t */
    ShmemRequestStruct!(
        name: c"Wal Summarizer Ctl".as_ptr(),
        size: size_of::<WalSummarizerData>() as isize,
        ptr: (&raw mut WalSummarizerCtl).cast::<*mut c_void>(),
    );
}

/*
 * Initialize shared memory for this module.
 */
unsafe extern "C" fn WalSummarizerShmemInit(_arg: *mut c_void) {
    /*
     * We're just filling in dummy values here -- the real initialization will
     * happen when GetOldestUnsummarizedLSN() is called for the first time.
     */
    (*WalSummarizerCtl).initialized = false;
    (*WalSummarizerCtl).summarized_tli = 0;
    (*WalSummarizerCtl).summarized_lsn = InvalidXLogRecPtr as XLogRecPtr;
    (*WalSummarizerCtl).lsn_is_exact = false;
    (*WalSummarizerCtl).summarizer_pgprocno = INVALID_PROC_NUMBER;
    (*WalSummarizerCtl).pending_lsn = InvalidXLogRecPtr as XLogRecPtr;
    ConditionVariableInit(&raw mut (*WalSummarizerCtl).summary_file_cv);
}

/*
 * Entry point for walsummarizer process.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WalSummarizerMain(_startup_data: *const c_void, startup_data_len: usize) {
    pg_func!(WalSummarizerMain);
    /* sigjmp_buf local_sigjmp_buf: in sigsetjmp_block() */
    let context: MemoryContext;

    /*
     * Within this function, 'current_lsn' and 'current_tli' refer to the
     * point from which the next WAL summary file should start. 'exact' is
     * true if 'current_lsn' is known to be the start of a WAL record or WAL
     * segment, and false if it might be in the middle of a record someplace.
     *
     * 'switch_lsn', is the LSN at which we need to switch to a new timeline.
     * If not set, we either haven't figured out the answer yet or we're
     * already on the latest timeline. 'descendant_tlis' stores an array of
     * future timeline IDs to which we know we'll need to switch, and
     * 'num_descendant_tlis' is the length of that array. The first element of
     * the array is the first timeline to which we will need to switch.
     */
    let mut current_lsn: XLogRecPtr = 0; /* uninitialized in the C */
    let mut current_tli: TimeLineID = 0; /* uninitialized in the C */
    let mut exact: bool = false; /* uninitialized in the C */
    let mut switch_lsn: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    let mut num_descendant_tlis: c_int = 0;
    let mut descendant_tlis: *mut TimeLineID = null_mut();

    Assert!(startup_data_len == 0);

    AuxiliaryProcessMainCommon();

    ereport!(DEBUG1, errmsg_internal!("WAL summarizer started"));

    /*
     * Properly accept or ignore signals the postmaster might send us
     */
    pqsignal(SIGHUP, Some(SignalHandlerForConfigReload));
    pqsignal(SIGINT, PG_SIG_IGN()); /* no query to cancel */
    pqsignal(SIGTERM, Some(SignalHandlerForShutdownRequest));
    /* SIGQUIT handler was already set up by InitPostmasterChild */
    pqsignal(SIGALRM, PG_SIG_IGN());
    pqsignal(SIGPIPE, PG_SIG_IGN());
    pqsignal(SIGUSR1, Some(procsignal_sigusr1_handler));
    pqsignal(SIGUSR2, PG_SIG_IGN()); /* not used */

    /* Advertise ourselves. */
    on_shmem_exit(Some(WalSummarizerShutdown), 0 as Datum);
    LWLockAcquire(WALSummarizerLock(), LW_EXCLUSIVE);
    (*WalSummarizerCtl).summarizer_pgprocno = MyProcNumber;
    LWLockRelease(WALSummarizerLock());

    /* Create and switch to a memory context that we can reset on error. */
    context = AllocSetContextCreate(
        TopMemoryContext,
        c"Wal Summarizer",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    MemoryContextSwitchTo(context);

    /*
     * Reset some signals that are accepted by postmaster but not here
     */
    pqsignal(SIGCHLD, PG_SIG_DFL());

    /*
     * If an exception is encountered, processing resumes here.
     *
     * (Port: the locals of the C that the code after the block uses are
     * declared above.  context is assigned before the block and read by both
     * closures.  current_lsn, current_tli and exact are reassigned by the
     * rest on every pass, before they are read.  switch_lsn,
     * num_descendant_tlis and descendant_tlis are carried from one iteration
     * of the loop to the next and are not volatile in the C, so their value
     * after an error is the compiler's choice.  Here they keep the last value
     * stored, as port/RULES.md section 7 rules ("Locals", rule 6) and as a
     * compiler that keeps such locals in memory gives (GCC does).  The
     * oracle, 19.0 built by Apple clang at -O2 for arm64, differs: in its
     * WalSummarizerMain the path out of sigsetjmp() -- the first pass and
     * every return from the recovery code -- stores the constants 0, NULL
     * and 0 into the loop's slots for the three (0x1002c2d48 to 0x1002c2d90),
     * so after an error it starts again with no switch point and no
     * descendant TLIs, leaks the old array and logs the "switch point" DEBUG1
     * message again.  The difference is recorded in port/HANDOFF.md for
     * compat/EXEMPTIONS.md.)
     */
    sigsetjmp_block(
        || {
            /* Since not using PG_TRY, must reset error stack by hand */
            error_context_stack = null_mut();

            /* Prevent interrupts while cleaning up */
            HOLD_INTERRUPTS();

            /* Report the error to the server log */
            EmitErrorReport();

            /* Release resources we might have acquired. */
            LWLockReleaseAll();
            ConditionVariableCancelSleep();
            pgstat_report_wait_end();
            pgaio_error_cleanup();
            ReleaseAuxProcessResources(false);
            AtEOXact_Files(false);
            AtEOXact_HashTables(false);

            /*
             * Now return to normal top-level context and clear ErrorContext for
             * next time.
             */
            MemoryContextSwitchTo(context);
            FlushErrorState();

            /* Flush any leaked data in the top-level context */
            MemoryContextReset(context);

            /* Now we can allow interrupts again */
            RESUME_INTERRUPTS();

            /*
             * Sleep for 10 seconds before attempting to resume operations in
             * order to avoid excessive logging.
             *
             * Many of the likely error conditions are things that will repeat
             * every time. For example, if the WAL can't be read or the summary
             * can't be written, only administrator action will cure the problem.
             * So a really fast retry time doesn't seem to be especially
             * beneficial, and it will clutter the logs.
             */
            let _ = WaitLatch(
                null_mut(),
                WL_TIMEOUT | WL_EXIT_ON_PM_DEATH,
                10000,
                WAIT_EVENT_WAL_SUMMARIZER_ERROR as uint32,
            );
        },
        || {
            /* We can now handle ereport(ERROR) */
            /* PG_exception_stack = &local_sigjmp_buf; (sigsetjmp_block's) */

            /*
             * Unblock signals (they were blocked when the postmaster forked us)
             */
            sigprocmask(SIG_SETMASK, &raw const UnBlockSig, null_mut());

            /*
             * Fetch information about previous progress from shared memory, and ask
             * GetOldestUnsummarizedLSN to reset pending_lsn to summarized_lsn. We
             * might be recovering from an error, and if so, pending_lsn might have
             * advanced past summarized_lsn, but any WAL we read previously has been
             * lost and will need to be reread.
             *
             * If we discover that WAL summarization is not enabled, just exit.
             */
            current_lsn = GetOldestUnsummarizedLSN(&raw mut current_tli, &raw mut exact);
            if !XLogRecPtrIsValid(current_lsn) {
                proc_exit(0);
            }

            /*
             * Loop forever
             */
            loop {
                let latest_lsn: XLogRecPtr;
                let mut latest_tli: TimeLineID = 0; /* uninitialized in the C */
                let maximum_lsn: XLogRecPtr;
                let end_of_summary_lsn: XLogRecPtr;

                /* Flush any leaked data in the top-level context */
                MemoryContextReset(context);

                /* Process any signals received recently. */
                ProcessWalSummarizerInterrupts();

                /* If it's time to remove any old WAL summaries, do that now. */
                MaybeRemoveOldWalSummaries();

                /* Find the LSN and TLI up to which we can safely summarize. */
                latest_lsn = GetLatestLSN(&raw mut latest_tli);

                /*
                 * If we're summarizing a historic timeline and we haven't yet
                 * computed the point at which to switch to the next timeline, do that
                 * now.
                 *
                 * Note that if this is a standby, what was previously the current
                 * timeline could become historic at any time.
                 *
                 * We could try to make this more efficient by caching the results of
                 * readTimeLineHistory when latest_tli has not changed, but since we
                 * only have to do this once per timeline switch, we probably wouldn't
                 * save any significant amount of work in practice.
                 */
                if current_tli != latest_tli && !XLogRecPtrIsValid(switch_lsn) {
                    let tles: *mut List = readTimeLineHistory(latest_tli);
                    let mut new_num_descendant_tlis: c_int = 0; /* uninitialized in the C */
                    let mut new_descendant_tlis: *mut TimeLineID = null_mut(); /* uninitialized in the C */

                    /*
                     * Make sure that the array of descendant TLIs get stored into
                     * TopMemoryContext.
                     */
                    MemoryContextSwitchTo(TopMemoryContext);
                    switch_lsn = WalSummarizerSwitchPoint(
                        current_tli,
                        tles,
                        &raw mut new_num_descendant_tlis,
                        &raw mut new_descendant_tlis,
                    );
                    MemoryContextSwitchTo(context);

                    /*
                     * Free any old array of descendant TLIs and install the new
                     * values.
                     */
                    if !descendant_tlis.is_null() {
                        pfree(descendant_tlis.cast::<c_void>());
                    }
                    num_descendant_tlis = new_num_descendant_tlis;
                    descendant_tlis = new_descendant_tlis;

                    /* Debug message. */
                    ereport!(
                        DEBUG1,
                        errmsg_internal!(
                            "switch point from TLI %u to TLI %u is at %X/%08X",
                            current_tli,
                            *descendant_tlis,
                            /* LSN_FORMAT_ARGS(switch_lsn) */
                            (switch_lsn >> 32) as uint32,
                            switch_lsn as uint32
                        )
                    );
                }

                /*
                 * If we've reached the switch LSN, we can't summarize anything else
                 * on this timeline. Switch to the next timeline and go around again,
                 * backing up to the exact switch point if we passed it.
                 */
                if XLogRecPtrIsValid(switch_lsn) && current_lsn >= switch_lsn {
                    /* Restart summarization from switch point. */
                    Assert!(num_descendant_tlis > 0);
                    current_tli = *descendant_tlis;
                    current_lsn = switch_lsn;

                    /* Switch point, if any, and future TLIs, not yet known. */
                    switch_lsn = InvalidXLogRecPtr as XLogRecPtr;
                    num_descendant_tlis = 0;
                    pfree(descendant_tlis.cast::<c_void>());
                    descendant_tlis = null_mut();

                    /* Update (really, rewind, if needed) state in shared memory. */
                    LWLockAcquire(WALSummarizerLock(), LW_EXCLUSIVE);
                    (*WalSummarizerCtl).summarized_lsn = current_lsn;
                    (*WalSummarizerCtl).summarized_tli = current_tli;
                    (*WalSummarizerCtl).lsn_is_exact = true;
                    (*WalSummarizerCtl).pending_lsn = current_lsn;
                    LWLockRelease(WALSummarizerLock());

                    continue;
                }

                /* Summarize WAL. */
                maximum_lsn = if XLogRecPtrIsValid(switch_lsn) {
                    switch_lsn
                } else {
                    latest_lsn
                };
                end_of_summary_lsn = SummarizeWAL(
                    current_tli,
                    current_lsn,
                    exact,
                    switch_lsn,
                    maximum_lsn,
                    num_descendant_tlis,
                    descendant_tlis,
                );
                Assert!(XLogRecPtrIsValid(end_of_summary_lsn));
                Assert!(end_of_summary_lsn >= current_lsn);

                /*
                 * Update state for next loop iteration.
                 *
                 * Next summary file should start from exactly where this one ended.
                 */
                current_lsn = end_of_summary_lsn;
                exact = true;

                /* Update state in shared memory. */
                LWLockAcquire(WALSummarizerLock(), LW_EXCLUSIVE);
                (*WalSummarizerCtl).summarized_lsn = end_of_summary_lsn;
                (*WalSummarizerCtl).summarized_tli = current_tli;
                (*WalSummarizerCtl).lsn_is_exact = true;
                (*WalSummarizerCtl).pending_lsn = end_of_summary_lsn;
                LWLockRelease(WALSummarizerLock());

                /* Wake up anyone waiting for more summary files to be written. */
                ConditionVariableBroadcast(&raw mut (*WalSummarizerCtl).summary_file_cv);
            }
        },
    );
}

/*
 * Get information about the state of the WAL summarizer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetWalSummarizerState(
    summarized_tli: *mut TimeLineID,
    summarized_lsn: *mut XLogRecPtr,
    pending_lsn: *mut XLogRecPtr,
    summarizer_pid: *mut c_int,
) {
    LWLockAcquire(WALSummarizerLock(), LW_SHARED);
    if !(*WalSummarizerCtl).initialized {
        /*
         * If initialized is false, the rest of the structure contents are
         * undefined.
         */
        *summarized_tli = 0;
        *summarized_lsn = InvalidXLogRecPtr as XLogRecPtr;
        *pending_lsn = InvalidXLogRecPtr as XLogRecPtr;
        *summarizer_pid = -1;
    } else {
        let summarizer_pgprocno: c_int = (*WalSummarizerCtl).summarizer_pgprocno;

        *summarized_tli = (*WalSummarizerCtl).summarized_tli;
        *summarized_lsn = (*WalSummarizerCtl).summarized_lsn;
        if summarizer_pgprocno == INVALID_PROC_NUMBER {
            /*
             * If the summarizer has exited, the fact that it had processed
             * beyond summarized_lsn is irrelevant now.
             */
            *pending_lsn = (*WalSummarizerCtl).summarized_lsn;
            *summarizer_pid = -1;
        } else {
            *pending_lsn = (*WalSummarizerCtl).pending_lsn;

            /*
             * We're not fussed about inexact answers here, since they could
             * become stale instantly, so we don't bother taking the lock, but
             * make sure that invalid PID values are normalized to -1.
             */
            *summarizer_pid = (*GetPGProcByNumber(summarizer_pgprocno)).pid;
            if *summarizer_pid <= 0 {
                *summarizer_pid = -1;
            }
        }
    }
    LWLockRelease(WALSummarizerLock());
}

/*
 * Get the oldest LSN in this server's timeline history that has not yet been
 * summarized, and update shared memory state as appropriate.
 *
 * If *tli != NULL, it will be set to the TLI for the LSN that is returned.
 *
 * If *lsn_is_exact != NULL, it will be set to true if the returned LSN is
 * necessarily the start of a WAL record and false if it's just the beginning
 * of a WAL segment.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetOldestUnsummarizedLSN(
    tli: *mut TimeLineID,
    lsn_is_exact: *mut bool,
) -> XLogRecPtr {
    pg_func!(GetOldestUnsummarizedLSN);
    let mut latest_tli: TimeLineID = 0; /* uninitialized in the C */
    let mut n: c_int;
    let tles: *mut List;
    let mut unsummarized_lsn: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    let mut unsummarized_tli: TimeLineID = 0;
    let mut should_make_exact: bool = false;
    let existing_summaries: *mut List;
    let mut lc: *mut ListCell;
    let am_wal_summarizer: bool = AmWalSummarizerProcess();

    /* If not summarizing WAL, do nothing. */
    if !summarize_wal {
        return InvalidXLogRecPtr as XLogRecPtr;
    }

    /*
     * If we are not the WAL summarizer process, then we normally just want to
     * read the values from shared memory. However, as an exception, if shared
     * memory hasn't been initialized yet, then we need to do that so that we
     * can read legal values and not remove any WAL too early.
     */
    if !am_wal_summarizer {
        LWLockAcquire(WALSummarizerLock(), LW_SHARED);

        if (*WalSummarizerCtl).initialized {
            unsummarized_lsn = (*WalSummarizerCtl).summarized_lsn;
            if !tli.is_null() {
                *tli = (*WalSummarizerCtl).summarized_tli;
            }
            if !lsn_is_exact.is_null() {
                *lsn_is_exact = (*WalSummarizerCtl).lsn_is_exact;
            }
            LWLockRelease(WALSummarizerLock());
            return unsummarized_lsn;
        }

        LWLockRelease(WALSummarizerLock());
    }

    /*
     * Find the oldest timeline on which WAL still exists, and the earliest
     * segment for which it exists.
     *
     * Note that we do this every time the WAL summarizer process restarts or
     * recovers from an error, in case the contents of pg_wal have changed
     * under us e.g. if some files were removed, either manually - which
     * shouldn't really happen, but might - or by postgres itself, if
     * summarize_wal was turned off and then back on again.
     */
    let _ = GetLatestLSN(&raw mut latest_tli);
    tles = readTimeLineHistory(latest_tli);
    /* list_length() - 1 is at least -1 */
    n = list_length(tles) - 1;
    while n >= 0 {
        let tle: *mut TimeLineHistoryEntry = list_nth(tles, n).cast::<TimeLineHistoryEntry>();
        let oldest_segno: XLogSegNo;

        oldest_segno = XLogGetOldestSegno((*tle).tli);
        if oldest_segno != 0 {
            /* Compute oldest LSN that still exists on disk. */
            XLogSegNoOffsetToRecPtr(oldest_segno, 0, wal_segment_size, &raw mut unsummarized_lsn);

            unsummarized_tli = (*tle).tli;
            break;
        }
        n -= 1;
    }

    /*
     * Don't try to summarize anything older than the end LSN of the newest
     * summary file that exists for this timeline.
     */
    existing_summaries = GetWalSummaries(
        unsummarized_tli,
        InvalidXLogRecPtr as XLogRecPtr,
        InvalidXLogRecPtr as XLogRecPtr,
    );
    foreach!(lc, existing_summaries, {
        let ws: *mut WalSummaryFile = (*lfirst(lc)).cast::<WalSummaryFile>();

        if (*ws).end_lsn > unsummarized_lsn {
            unsummarized_lsn = (*ws).end_lsn;
            should_make_exact = true;
        }
    });

    /* It really should not be possible for us to find no WAL. */
    if unsummarized_tli == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INTERNAL_ERROR),
            errmsg_internal!("no WAL found on timeline %u", latest_tli)
        );
    }

    /*
     * If we're the WAL summarizer, we always want to store the values we just
     * computed into shared memory, because those are the values we're going
     * to use to drive our operation, and so they are the authoritative
     * values. Otherwise, we only store values into shared memory if shared
     * memory is uninitialized. Our values are not canonical in such a case,
     * but it's better to have something than nothing, to guide WAL retention.
     */
    LWLockAcquire(WALSummarizerLock(), LW_EXCLUSIVE);
    if am_wal_summarizer || !(*WalSummarizerCtl).initialized {
        (*WalSummarizerCtl).initialized = true;
        (*WalSummarizerCtl).summarized_lsn = unsummarized_lsn;
        (*WalSummarizerCtl).summarized_tli = unsummarized_tli;
        (*WalSummarizerCtl).lsn_is_exact = should_make_exact;
        (*WalSummarizerCtl).pending_lsn = unsummarized_lsn;
    } else {
        unsummarized_lsn = (*WalSummarizerCtl).summarized_lsn;
    }

    /* Also return the to the caller as required. */
    if !tli.is_null() {
        *tli = (*WalSummarizerCtl).summarized_tli;
    }
    if !lsn_is_exact.is_null() {
        *lsn_is_exact = (*WalSummarizerCtl).lsn_is_exact;
    }
    LWLockRelease(WALSummarizerLock());

    unsummarized_lsn
}

/*
 * Wake up the WAL summarizer process.
 *
 * This might not work, because there's no guarantee that the WAL summarizer
 * process was successfully started, and it also might have started but
 * subsequently terminated. So, under normal circumstances, this will get the
 * latch set, but there's no guarantee.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WakeupWalSummarizer() {
    let pgprocno: ProcNumber;

    if WalSummarizerCtl.is_null() {
        return;
    }

    LWLockAcquire(WALSummarizerLock(), LW_SHARED);
    pgprocno = (*WalSummarizerCtl).summarizer_pgprocno;
    LWLockRelease(WALSummarizerLock());

    if pgprocno != INVALID_PROC_NUMBER {
        SetLatch(&raw mut (*GetPGProcByNumber(pgprocno)).procLatch);
    }
}

/*
 * Wait until WAL summarization reaches the given LSN, but time out with an
 * error if the summarizer seems to be stick.
 *
 * Returns immediately if summarize_wal is turned off while we wait. Caller
 * is expected to handle this case, if necessary.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WaitForWalSummarization(lsn: XLogRecPtr) {
    pg_func!(WaitForWalSummarization);
    let initial_time: TimestampTz;
    let mut cycle_time: TimestampTz;
    let mut current_time: TimestampTz;
    let mut prior_pending_lsn: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    let mut deadcycles: c_int = 0;

    cycle_time = GetCurrentTimestamp();
    initial_time = cycle_time;

    loop {
        let mut timeout_in_ms: c_long = 10000;
        let summarized_lsn: XLogRecPtr;
        let pending_lsn: XLogRecPtr;

        CHECK_FOR_INTERRUPTS();

        /* If WAL summarization is disabled while we're waiting, give up. */
        if !summarize_wal {
            return;
        }

        /*
         * If the LSN summarized on disk has reached the target value, stop.
         */
        LWLockAcquire(WALSummarizerLock(), LW_SHARED);
        summarized_lsn = (*WalSummarizerCtl).summarized_lsn;
        pending_lsn = (*WalSummarizerCtl).pending_lsn;
        LWLockRelease(WALSummarizerLock());

        /* If WAL summarization has progressed sufficiently, stop waiting. */
        if summarized_lsn >= lsn {
            break;
        }

        /* Recheck current time. */
        current_time = GetCurrentTimestamp();

        /* Have we finished the current cycle of waiting? */
        if TimestampDifferenceMilliseconds(cycle_time, current_time) >= timeout_in_ms {
            let elapsed_seconds: c_long;

            /* Begin new wait cycle. */
            /* the long converted to int64 */
            cycle_time = TimestampTzPlusMilliseconds(cycle_time, timeout_in_ms as int64);

            /*
             * Keep track of the number of cycles during which there has been
             * no progression of pending_lsn. If pending_lsn is not advancing,
             * that means that not only are no new files appearing on disk,
             * but we're not even incorporating new records into the in-memory
             * state.
             */
            if pending_lsn > prior_pending_lsn {
                prior_pending_lsn = pending_lsn;
                deadcycles = 0;
            } else {
                /* deadcycles is reset or reported before it reaches 6 */
                deadcycles += 1;
            }

            /*
             * If we've managed to wait for an entire minute without the WAL
             * summarizer absorbing a single WAL record, error out; probably
             * something is wrong.
             *
             * We could consider also erroring out if the summarizer is taking
             * too long to catch up, but it's not clear what rate of progress
             * would be acceptable and what would be too slow. So instead, we
             * just try to error out in the case where there's no progress at
             * all. That seems likely to catch a reasonable number of the
             * things that can go wrong in practice (e.g. the summarizer
             * process is completely hung, say because somebody hooked up a
             * debugger to it or something) without giving up too quickly when
             * the system is just slow.
             */
            if deadcycles >= 6 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!("WAL summarization is not progressing"),
                    errdetail!(
                        "Summarization is needed through %X/%08X, but is stuck at %X/%08X on disk and %X/%08X in memory.",
                        /* LSN_FORMAT_ARGS(lsn) */
                        (lsn >> 32) as uint32,
                        lsn as uint32,
                        /* LSN_FORMAT_ARGS(summarized_lsn) */
                        (summarized_lsn >> 32) as uint32,
                        summarized_lsn as uint32,
                        /* LSN_FORMAT_ARGS(pending_lsn) */
                        (pending_lsn >> 32) as uint32,
                        pending_lsn as uint32
                    )
                );
            }

            /*
             * Otherwise, just let the user know what's happening.
             */
            elapsed_seconds = TimestampDifferenceMilliseconds(initial_time, current_time) / 1000;
            ereport!(
                WARNING,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg_plural!(
                    "still waiting for WAL summarization through %X/%08X after %ld second",
                    "still waiting for WAL summarization through %X/%08X after %ld seconds",
                    elapsed_seconds as c_ulong,
                    /* LSN_FORMAT_ARGS(lsn) */
                    (lsn >> 32) as uint32,
                    lsn as uint32,
                    elapsed_seconds
                ),
                errdetail!(
                    "Summarization has reached %X/%08X on disk and %X/%08X in memory.",
                    /* LSN_FORMAT_ARGS(summarized_lsn) */
                    (summarized_lsn >> 32) as uint32,
                    summarized_lsn as uint32,
                    /* LSN_FORMAT_ARGS(pending_lsn) */
                    (pending_lsn >> 32) as uint32,
                    pending_lsn as uint32
                )
            );
        }

        /*
         * Align the wait time to prevent drift. This doesn't really matter,
         * but we'd like the warnings about how long we've been waiting to say
         * 10 seconds, 20 seconds, 30 seconds, 40 seconds ... without ever
         * drifting to something that is not a multiple of ten.
         */
        timeout_in_ms =
            timeout_in_ms.wrapping_sub(TimestampDifferenceMilliseconds(cycle_time, current_time));

        /* Wait and see. */
        ConditionVariableTimedSleep(
            &raw mut (*WalSummarizerCtl).summary_file_cv,
            timeout_in_ms,
            WAIT_EVENT_WAL_SUMMARY_READY as uint32,
        );
    }

    ConditionVariableCancelSleep();
}

/*
 * On exit, update shared memory to make it clear that we're no longer
 * running.
 */
unsafe extern "C" fn WalSummarizerShutdown(_code: c_int, _arg: Datum) {
    LWLockAcquire(WALSummarizerLock(), LW_EXCLUSIVE);
    (*WalSummarizerCtl).summarizer_pgprocno = INVALID_PROC_NUMBER;
    LWLockRelease(WALSummarizerLock());
}

/*
 * Get the latest LSN that is eligible to be summarized, and set *tli to the
 * corresponding timeline.
 */
unsafe fn GetLatestLSN(tli: *mut TimeLineID) -> XLogRecPtr {
    if !RecoveryInProgress() {
        /* Don't summarize WAL before it's flushed. */
        GetFlushRecPtr(tli)
    } else {
        let flush_lsn: XLogRecPtr;
        let mut flush_tli: TimeLineID = 0; /* uninitialized in the C */
        let replay_lsn: XLogRecPtr;
        let mut replay_tli: TimeLineID = 0; /* uninitialized in the C */
        let insert_tli: TimeLineID;

        /*
         * After the insert TLI has been set and before the control file has
         * been updated to show the DB in production, RecoveryInProgress()
         * will return true, because it's not yet safe for all backends to
         * begin writing WAL. However, replay has already ceased, so from our
         * point of view, recovery is already over. We should summarize up to
         * where replay stopped and then prepare to resume at the start of the
         * insert timeline.
         */
        insert_tli = GetWALInsertionTimeLineIfSet();
        if insert_tli != 0 {
            *tli = insert_tli;
            return GetXLogReplayRecPtr(null_mut());
        }

        /*
         * What we really want to know is how much WAL has been flushed to
         * disk, but the only flush position available is the one provided by
         * the walreceiver, which may not be running, because this could be
         * crash recovery or recovery via restore_command. So use either the
         * WAL receiver's flush position or the replay position, whichever is
         * further ahead, on the theory that if the WAL has been replayed then
         * it must also have been flushed to disk.
         */
        flush_lsn = GetWalRcvFlushRecPtr(null_mut(), &raw mut flush_tli);
        replay_lsn = GetXLogReplayRecPtr(&raw mut replay_tli);
        if flush_lsn > replay_lsn {
            *tli = flush_tli;
            flush_lsn
        } else {
            *tli = replay_tli;
            replay_lsn
        }
    }
}

/*
 * Compute the LSN at which we switched from current_tli to some later timeline.
 * 'tles' must be the timeline history of the latest timeline.
 *
 * As a side effect, we set *num_descendant_tlis to the number of later TLIs that
 * appear in the timeline history, and *descendant_tlis to an array of those TLIs,
 * starting with immediate successor of current_tli.
 */
unsafe fn WalSummarizerSwitchPoint(
    current_tli: TimeLineID,
    tles: *mut List,
    num_descendant_tlis: *mut c_int,
    descendant_tlis: *mut *mut TimeLineID,
) -> XLogRecPtr {
    pg_func!(WalSummarizerSwitchPoint);
    let mut switch_lsn: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    let mut count: c_int = 0;

    /*
     * Find the switch point and, at the same time, count the number of TLIs
     * in this history that are descendants of that TLI.
     */
    foreach_ptr!(TimeLineHistoryEntry, tle, tle__state, tles, {
        if (*tle).tli == current_tli {
            switch_lsn = (*tle).end;
            break;
        }
        /* count is below the list's length */
        count += 1;
    });

    /* Sanity checks. */
    if !XLogRecPtrIsValid(switch_lsn) {
        ereport!(
            ERROR,
            errmsg!(
                "requested timeline %u is not in this server's history",
                current_tli
            )
        );
    }
    if count == 0 {
        elog!(
            ERROR,
            "cannot compute switch point for current TLI %u",
            current_tli
        );
    }

    /*
     * Generate an array of TLIs that are part of this history and descendants
     * of current_tli. The TLE list starts with the newest timeline and works
     * backward toward older timelines; we want the opposite ordering.
     */
    *num_descendant_tlis = count;
    /* the int converted to Size */
    *descendant_tlis = palloc_array::<TimeLineID>(count as Size);
    let mut i: c_int = 0;
    while i < count {
        let tle: *mut TimeLineHistoryEntry;

        /* count - i - 1 is between 0 and count - 1 */
        tle = list_nth(tles, count - i - 1).cast::<TimeLineHistoryEntry>();
        *(*descendant_tlis).offset(i as isize) = (*tle).tli;
        i += 1;
    }

    /* Return value is the switchpoint. */
    switch_lsn
}

/*
 * Interrupt handler for main loop of WAL summarizer process.
 */
unsafe fn ProcessWalSummarizerInterrupts() {
    pg_func!(ProcessWalSummarizerInterrupts);

    if read_volatile(&raw const ProcSignalBarrierPending) != 0 {
        ProcessProcSignalBarrier();
    }

    if read_volatile(&raw const ConfigReloadPending) != 0 {
        write_volatile(&raw mut ConfigReloadPending, false as sig_atomic_t);
        ProcessConfigFile(PGC_SIGHUP);
    }

    if read_volatile(&raw const ShutdownRequestPending) != 0 || !summarize_wal {
        ereport!(DEBUG1, errmsg_internal!("WAL summarizer shutting down"));
        proc_exit(0);
    }

    /* Perform logging of memory contexts of this process */
    if read_volatile(&raw const LogMemoryContextPending) != 0 {
        ProcessLogMemoryContextInterrupt();
    }
}

/*
 * Summarize a range of WAL records on a single timeline.
 *
 * 'tli' is the timeline to be summarized.
 *
 * 'start_lsn' is the point at which we should start summarizing. If this
 * value comes from the end LSN of the previous record as returned by the
 * xlogreader machinery, 'exact' should be true; otherwise, 'exact' should
 * be false, and this function will search forward for the start of a valid
 * WAL record.
 *
 * 'switch_lsn' is the point at which we should switch to a later timeline,
 * if we're summarizing a historic timeline.
 *
 * 'maximum_lsn' identifies the point beyond which we can't count on being
 * able to read any more WAL. It should be the switch point when reading a
 * historic timeline, or the most-recently-measured end of WAL when reading
 * the current timeline.
 *
 * The return value is the LSN at which the WAL summary actually ends. Most
 * often, a summary file ends because we notice that a checkpoint has
 * occurred and reach the redo pointer of that checkpoint, but sometimes
 * we stop for other reasons, such as a timeline switch.
 */
/* summary_end_lsn's initializer and its assignment where XLogFindNextRecord()
 * hits end of WAL are overwritten on every path before they are read, as in
 * the C; summary_start_lsn's zero is the zero value of section 2 */
/* XL_ROUTINE! names every field of XLogReaderRoutine here, as the C does,
 * so its zeroed rest is empty */
#[allow(unused_assignments, clippy::needless_update)]
unsafe fn SummarizeWAL(
    tli: TimeLineID,
    start_lsn: XLogRecPtr,
    exact: bool,
    mut switch_lsn: XLogRecPtr,
    maximum_lsn: XLogRecPtr,
    num_descendant_tlis: c_int,
    descendant_tlis: *mut TimeLineID,
) -> XLogRecPtr {
    pg_func!(SummarizeWAL);
    let private_data: *mut SummarizerReadLocalXLogPrivate;
    let xlogreader: *mut XLogReaderState;
    let mut summary_start_lsn: XLogRecPtr = 0; /* uninitialized in the C */
    let mut summary_end_lsn: XLogRecPtr = switch_lsn;
    let mut temp_path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize]; /* uninitialized in the C */
    let mut final_path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize]; /* uninitialized in the C */
    let mut io: WalSummaryIO = WalSummaryIO {
        file: 0,
        filepos: 0,
    }; /* uninitialized in the C */
    let brtab: *mut BlockRefTable = CreateEmptyBlockRefTable();
    let mut fast_forward: bool = true;
    let mut errormsg: *mut c_char = null_mut(); /* uninitialized in the C */

    /* Initialize private data for xlogreader. */
    private_data = palloc0_object::<SummarizerReadLocalXLogPrivate>();
    (*private_data).tli = tli;
    (*private_data).historic = XLogRecPtrIsValid(switch_lsn);
    (*private_data).read_upto = maximum_lsn;
    (*private_data).num_descendant_tlis = num_descendant_tlis;
    (*private_data).descendant_tlis = descendant_tlis;

    /* Create xlogreader. */
    xlogreader = XLogReaderAllocate(
        wal_segment_size,
        null_mut(),
        XL_ROUTINE!(
            page_read: Some(summarizer_read_local_xlog_page),
            segment_open: Some(summarizer_wal_segment_open),
            segment_close: Some(wal_segment_close),
        ),
        private_data.cast::<c_void>(),
    );
    if xlogreader.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory"),
            errdetail!("Failed while allocating a WAL reading processor.")
        );
    }

    /*
     * When exact = false, we're starting from an arbitrary point in the WAL
     * and must search forward for the start of the next record.
     *
     * When exact = true, start_lsn should be either the LSN where a record
     * begins, or the LSN of a page where the page header is immediately
     * followed by the start of a new record. XLogBeginRead should tolerate
     * either case.
     *
     * We need to allow for both cases because the behavior of xlogreader
     * varies. When a record spans two or more xlog pages, the ending LSN
     * reported by xlogreader will be the starting LSN of the following
     * record, but when an xlog page boundary falls between two records, the
     * end LSN for the first will be reported as the first byte of the
     * following page. We can't know until we read that page how large the
     * header will be, but we'll have to skip over it to find the next record.
     */
    if exact {
        /*
         * Even if start_lsn is the beginning of a page rather than the
         * beginning of the first record on that page, we should still use it
         * as the start LSN for the summary file. That's because we detect
         * missing summary files by looking for cases where the end LSN of one
         * file is less than the start LSN of the next file. When only a page
         * header is skipped, nothing has been missed.
         */
        XLogBeginRead(xlogreader, start_lsn);
        summary_start_lsn = start_lsn;
    } else {
        summary_start_lsn = XLogFindNextRecord(xlogreader, start_lsn, &raw mut errormsg);
        if !XLogRecPtrIsValid(summary_start_lsn) {
            /*
             * If we hit end-of-WAL while trying to find the next valid
             * record, we must be on a historic timeline that has no valid
             * records that begin after start_lsn and before end of WAL.
             */
            if (*private_data).end_of_wal {
                ereport!(
                    DEBUG1,
                    errmsg_internal!(
                        "could not read WAL from timeline %u at %X/%08X: end of WAL at %X/%08X",
                        tli,
                        /* LSN_FORMAT_ARGS(start_lsn) */
                        (start_lsn >> 32) as uint32,
                        start_lsn as uint32,
                        /* LSN_FORMAT_ARGS(private_data->read_upto) */
                        ((*private_data).read_upto >> 32) as uint32,
                        (*private_data).read_upto as uint32
                    )
                );

                /*
                 * The timeline ends at or after start_lsn, without containing
                 * any records. Thus, we must make sure the main loop does not
                 * iterate. If start_lsn is the end of the timeline, then we
                 * won't actually emit an empty summary file, but otherwise,
                 * we must, to capture the fact that the LSN range in question
                 * contains no interesting WAL records.
                 */
                summary_start_lsn = start_lsn;
                summary_end_lsn = (*private_data).read_upto;
                switch_lsn = (*xlogreader).EndRecPtr;
            } else if !errormsg.is_null() {
                ereport!(
                    ERROR,
                    errmsg!(
                        "could not find a valid record after %X/%08X: %s",
                        /* LSN_FORMAT_ARGS(start_lsn) */
                        (start_lsn >> 32) as uint32,
                        start_lsn as uint32,
                        errormsg
                    )
                );
            } else {
                ereport!(
                    ERROR,
                    errmsg!(
                        "could not find a valid record after %X/%08X",
                        /* LSN_FORMAT_ARGS(start_lsn) */
                        (start_lsn >> 32) as uint32,
                        start_lsn as uint32
                    )
                );
            }
        }

        /* We shouldn't go backward. */
        Assert!(summary_start_lsn >= start_lsn);
    }

    /*
     * Main loop: read xlog records one by one.
     */
    loop {
        let mut block_id: c_int;
        let record: *mut XLogRecord;
        let rmid: uint8;

        ProcessWalSummarizerInterrupts();

        /* We shouldn't go backward. */
        Assert!(summary_start_lsn <= (*xlogreader).EndRecPtr);

        /* Now read the next record. */
        record = XLogReadRecord(xlogreader, &raw mut errormsg);
        if record.is_null() {
            if (*private_data).end_of_wal {
                /*
                 * This timeline must be historic and must end before we were
                 * able to read a complete record.
                 */
                ereport!(
                    DEBUG1,
                    errmsg_internal!(
                        "could not read WAL from timeline %u at %X/%08X: end of WAL at %X/%08X",
                        tli,
                        /* LSN_FORMAT_ARGS(xlogreader->EndRecPtr) */
                        ((*xlogreader).EndRecPtr >> 32) as uint32,
                        (*xlogreader).EndRecPtr as uint32,
                        /* LSN_FORMAT_ARGS(private_data->read_upto) */
                        ((*private_data).read_upto >> 32) as uint32,
                        (*private_data).read_upto as uint32
                    )
                );
                /* Summary ends at end of WAL. */
                summary_end_lsn = (*private_data).read_upto;
                break;
            }
            if !errormsg.is_null() {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!(
                        "could not read WAL from timeline %u at %X/%08X: %s",
                        tli,
                        /* LSN_FORMAT_ARGS(xlogreader->EndRecPtr) */
                        ((*xlogreader).EndRecPtr >> 32) as uint32,
                        (*xlogreader).EndRecPtr as uint32,
                        errormsg
                    )
                );
            } else {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!(
                        "could not read WAL from timeline %u at %X/%08X",
                        tli,
                        /* LSN_FORMAT_ARGS(xlogreader->EndRecPtr) */
                        ((*xlogreader).EndRecPtr >> 32) as uint32,
                        (*xlogreader).EndRecPtr as uint32
                    )
                );
            }
        }

        /* We shouldn't go backward. */
        Assert!(summary_start_lsn <= (*xlogreader).EndRecPtr);

        if XLogRecPtrIsValid(switch_lsn) && (*xlogreader).ReadRecPtr >= switch_lsn {
            /*
             * Whoops! We've read a record that *starts* after the switch LSN,
             * contrary to our goal of reading only until we hit the first
             * record that ends at or after the switch LSN. Pretend we didn't
             * read it after all by bailing out of this loop right here,
             * before we do anything with this record.
             *
             * This can happen because the last record before the switch LSN
             * might be continued across multiple pages, and then we might
             * come to a page with XLP_FIRST_IS_OVERWRITE_CONTRECORD set. In
             * that case, the record that was continued across multiple pages
             * is incomplete and will be disregarded, and the read will
             * restart from the beginning of the page that is flagged
             * XLP_FIRST_IS_OVERWRITE_CONTRECORD.
             *
             * If this case occurs, we can fairly say that the current summary
             * file ends at the switch LSN exactly. The first record on the
             * page marked XLP_FIRST_IS_OVERWRITE_CONTRECORD will be
             * discovered when generating the next summary file.
             */
            summary_end_lsn = switch_lsn;
            break;
        }

        /*
         * Certain types of records require special handling. Redo points and
         * shutdown checkpoints trigger creation of new summary files and can
         * also cause us to enter or exit "fast forward" mode. Other types of
         * records can require special updates to the block reference table.
         */
        rmid = XLogRecGetRmid(xlogreader);
        /* the uint8 is promoted and compared with the enumerator */
        if rmid as RmgrIds == RM_XLOG_ID {
            let mut new_fast_forward: bool = false; /* uninitialized in the C */

            /*
             * If we've already processed some WAL records when we hit a redo
             * point or shutdown checkpoint, then we stop summarization before
             * including this record in the current file, so that it will be
             * the first record in the next file.
             *
             * When we hit one of those record types as the first record in a
             * file, we adjust our notion of whether we're fast-forwarding.
             * Any WAL generated with wal_level=minimal must be skipped
             * without actually generating any summary file, because an
             * incremental backup that crosses such WAL would be unsafe.
             */
            if SummarizeXlogRecord(xlogreader, &raw mut new_fast_forward) {
                if (*xlogreader).ReadRecPtr > summary_start_lsn {
                    summary_end_lsn = (*xlogreader).ReadRecPtr;
                    break;
                } else {
                    fast_forward = new_fast_forward;
                }
            }
        } else if !fast_forward {
            /*
             * This switch handles record types that require extra updates to
             * the contents of the block reference table.
             */
            match rmid as RmgrIds {
                RM_DBASE_ID => {
                    SummarizeDbaseRecord(xlogreader, brtab);
                }
                RM_SMGR_ID => {
                    SummarizeSmgrRecord(xlogreader, brtab);
                }
                RM_XACT_ID => {
                    SummarizeXactRecord(xlogreader, brtab);
                }
                _ => {}
            }
        }

        /*
         * If we're in fast-forward mode, we don't really need to do anything.
         * Otherwise, feed block references from xlog record to block
         * reference table.
         */
        if !fast_forward {
            block_id = 0;
            while block_id <= XLogRecMaxBlockId(xlogreader) {
                let mut rlocator: RelFileLocator = RelFileLocator {
                    spcOid: 0,
                    dbOid: 0,
                    relNumber: 0,
                }; /* uninitialized in the C */
                let mut forknum: ForkNumber = 0; /* uninitialized in the C */
                let mut blocknum: BlockNumber = 0; /* uninitialized in the C */

                /* the int block_id is converted to the parameter's uint8 */
                if !XLogRecGetBlockTagExtended(
                    xlogreader,
                    block_id as uint8,
                    &raw mut rlocator,
                    &raw mut forknum,
                    &raw mut blocknum,
                    null_mut(),
                ) {
                    block_id += 1;
                    continue;
                }

                /*
                 * As we do elsewhere, ignore the FSM fork, because it's not
                 * fully WAL-logged.
                 */
                if forknum != FSM_FORKNUM {
                    BlockRefTableMarkBlockModified(brtab, &raw const rlocator, forknum, blocknum);
                }
                /* block_id is at most max_block_id, below XLR_MAX_BLOCK_ID */
                block_id += 1;
            }
        }

        /* Update our notion of where this summary file ends. */
        summary_end_lsn = (*xlogreader).EndRecPtr;

        /* Also update shared memory. */
        LWLockAcquire(WALSummarizerLock(), LW_EXCLUSIVE);
        Assert!(summary_end_lsn >= (*WalSummarizerCtl).summarized_lsn);
        (*WalSummarizerCtl).pending_lsn = summary_end_lsn;
        LWLockRelease(WALSummarizerLock());

        /*
         * If we have a switch LSN and have reached it, stop before reading
         * the next record.
         */
        if XLogRecPtrIsValid(switch_lsn) && (*xlogreader).EndRecPtr >= switch_lsn {
            break;
        }
    }

    /* Destroy xlogreader. */
    pfree((*xlogreader).private_data);
    XLogReaderFree(xlogreader);

    /*
     * If a timeline switch occurs, we may fail to make any progress at all
     * before exiting the loop above. If that happens, we don't write a WAL
     * summary file at all. We can also skip writing a file if we're in
     * fast-forward mode.
     */
    if summary_end_lsn > summary_start_lsn && !fast_forward {
        /* Generate temporary and final path name. */
        snprintf!(
            temp_path.as_mut_ptr(),
            MAXPGPATH as usize,
            "pg_wal/summaries/temp.summary"
        );
        snprintf!(
            final_path.as_mut_ptr(),
            MAXPGPATH as usize,
            "pg_wal/summaries/%08X%08X%08X%08X%08X.summary",
            tli,
            /* LSN_FORMAT_ARGS(summary_start_lsn) */
            (summary_start_lsn >> 32) as uint32,
            summary_start_lsn as uint32,
            /* LSN_FORMAT_ARGS(summary_end_lsn) */
            (summary_end_lsn >> 32) as uint32,
            summary_end_lsn as uint32
        );

        /* Open the temporary file for writing. */
        io.filepos = 0;
        io.file = PathNameOpenFile(temp_path.as_ptr(), O_WRONLY | O_CREAT | O_TRUNC);
        if io.file < 0 {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not create file \"%s\": %m", temp_path.as_ptr())
            );
        }

        /* Write the data. */
        WriteBlockRefTable(brtab, Some(WriteWalSummary), (&raw mut io).cast::<c_void>());

        /* Close temporary file and shut down xlogreader. */
        FileClose(io.file);

        /* Tell the user what we did. */
        ereport!(
            DEBUG1,
            errmsg_internal!(
                "summarized WAL on TLI %u from %X/%08X to %X/%08X",
                tli,
                /* LSN_FORMAT_ARGS(summary_start_lsn) */
                (summary_start_lsn >> 32) as uint32,
                summary_start_lsn as uint32,
                /* LSN_FORMAT_ARGS(summary_end_lsn) */
                (summary_end_lsn >> 32) as uint32,
                summary_end_lsn as uint32
            )
        );

        /* Durably rename the new summary into place. */
        durable_rename(temp_path.as_ptr(), final_path.as_ptr(), ERROR);
    }

    /* If we skipped a non-zero amount of WAL, log a debug message. */
    if summary_end_lsn > summary_start_lsn && fast_forward {
        ereport!(
            DEBUG1,
            errmsg_internal!(
                "skipped summarizing WAL on TLI %u from %X/%08X to %X/%08X",
                tli,
                /* LSN_FORMAT_ARGS(summary_start_lsn) */
                (summary_start_lsn >> 32) as uint32,
                summary_start_lsn as uint32,
                /* LSN_FORMAT_ARGS(summary_end_lsn) */
                (summary_end_lsn >> 32) as uint32,
                summary_end_lsn as uint32
            )
        );
    }

    summary_end_lsn
}

/*
 * Special handling for WAL records with RM_DBASE_ID.
 */
unsafe fn SummarizeDbaseRecord(xlogreader: *mut XLogReaderState, brtab: *mut BlockRefTable) {
    /* the uint8 promoted to int, masked, converted back to uint8 */
    let info: uint8 = (XLogRecGetInfo(xlogreader) as c_int & !XLR_INFO_MASK) as uint8;

    /*
     * We use relfilenode zero for a given database OID and tablespace OID to
     * indicate that all relations with that pair of IDs have been recreated
     * if they exist at all. Effectively, we're setting a limit block of 0 for
     * all such relfilenodes.
     *
     * Technically, this special handling is only needed in the case of
     * XLOG_DBASE_CREATE_FILE_COPY, because that can create a whole bunch of
     * relation files in a directory without logging anything specific to each
     * one. If we didn't mark the whole DB OID/TS OID combination in some way,
     * then a tablespace that was dropped after the reference backup and
     * recreated using the FILE_COPY method prior to the incremental backup
     * would look just like one that was never touched at all, which would be
     * catastrophic.
     *
     * But it seems best to adopt this treatment for all records that drop or
     * create a DB OID/TS OID combination. That's similar to how we treat the
     * limit block for individual relations, and it's an extra layer of safety
     * here. We can never lose data by marking more stuff as needing to be
     * backed up in full.
     */
    if info as c_int == XLOG_DBASE_CREATE_FILE_COPY {
        let xlrec: *mut xl_dbase_create_file_copy_rec;
        let mut rlocator: RelFileLocator = RelFileLocator {
            spcOid: 0,
            dbOid: 0,
            relNumber: 0,
        }; /* uninitialized in the C */

        xlrec = XLogRecGetData(xlogreader).cast::<xl_dbase_create_file_copy_rec>();
        rlocator.spcOid = (*xlrec).tablespace_id;
        rlocator.dbOid = (*xlrec).db_id;
        rlocator.relNumber = 0;
        BlockRefTableSetLimitBlock(brtab, &raw const rlocator, MAIN_FORKNUM, 0);
    } else if info as c_int == XLOG_DBASE_CREATE_WAL_LOG {
        let xlrec: *mut xl_dbase_create_wal_log_rec;
        let mut rlocator: RelFileLocator = RelFileLocator {
            spcOid: 0,
            dbOid: 0,
            relNumber: 0,
        }; /* uninitialized in the C */

        xlrec = XLogRecGetData(xlogreader).cast::<xl_dbase_create_wal_log_rec>();
        rlocator.spcOid = (*xlrec).tablespace_id;
        rlocator.dbOid = (*xlrec).db_id;
        rlocator.relNumber = 0;
        BlockRefTableSetLimitBlock(brtab, &raw const rlocator, MAIN_FORKNUM, 0);
    } else if info as c_int == XLOG_DBASE_DROP {
        let xlrec: *mut xl_dbase_drop_rec;
        let mut rlocator: RelFileLocator = RelFileLocator {
            spcOid: 0,
            dbOid: 0,
            relNumber: 0,
        }; /* uninitialized in the C */
        let mut i: c_int;

        xlrec = XLogRecGetData(xlogreader).cast::<xl_dbase_drop_rec>();
        rlocator.dbOid = (*xlrec).db_id;
        rlocator.relNumber = 0;
        i = 0;
        while i < (*xlrec).ntablespaces {
            rlocator.spcOid = *(&raw const (*xlrec).tablespace_ids)
                .cast::<Oid>()
                .offset(i as isize);
            BlockRefTableSetLimitBlock(brtab, &raw const rlocator, MAIN_FORKNUM, 0);
            i += 1;
        }
    }
}

/*
 * Special handling for WAL records with RM_SMGR_ID.
 */
unsafe fn SummarizeSmgrRecord(xlogreader: *mut XLogReaderState, brtab: *mut BlockRefTable) {
    /* the uint8 promoted to int, masked, converted back to uint8 */
    let info: uint8 = (XLogRecGetInfo(xlogreader) as c_int & !XLR_INFO_MASK) as uint8;

    if info as c_int == XLOG_SMGR_CREATE {
        let xlrec: *mut xl_smgr_create;

        /*
         * If a new relation fork is created on disk, there is no point
         * tracking anything about which blocks have been modified, because
         * the whole thing will be new. Hence, set the limit block for this
         * fork to 0.
         *
         * Ignore the FSM fork, which is not fully WAL-logged.
         */
        xlrec = XLogRecGetData(xlogreader).cast::<xl_smgr_create>();

        if (*xlrec).forkNum != FSM_FORKNUM {
            BlockRefTableSetLimitBlock(brtab, &raw const (*xlrec).rlocator, (*xlrec).forkNum, 0);
        }
    } else if info as c_int == XLOG_SMGR_TRUNCATE {
        let xlrec: *mut xl_smgr_truncate;

        xlrec = XLogRecGetData(xlogreader).cast::<xl_smgr_truncate>();

        /*
         * If a relation fork is truncated on disk, there is no point in
         * tracking anything about block modifications beyond the truncation
         * point.
         *
         * We ignore SMGR_TRUNCATE_FSM here because the FSM isn't fully
         * WAL-logged and thus we can't track modified blocks for it anyway.
         */
        if ((*xlrec).flags & SMGR_TRUNCATE_HEAP) != 0 {
            BlockRefTableSetLimitBlock(
                brtab,
                &raw const (*xlrec).rlocator,
                MAIN_FORKNUM,
                (*xlrec).blkno,
            );
        }
        if ((*xlrec).flags & SMGR_TRUNCATE_VM) != 0 {
            let vmlimit: BlockNumber = visibilitymap_truncation_length((*xlrec).blkno);

            BlockRefTableSetLimitBlock(
                brtab,
                &raw const (*xlrec).rlocator,
                VISIBILITYMAP_FORKNUM,
                vmlimit,
            );

            /*
             * visibilitymap_prepare_truncate() may clear trailing bits in the
             * last remaining VM page without WAL-logging the page.  Mark it
             * as modified so that incremental backups include its current
             * contents. Do this even at a VM page boundary, where no bits
             * need clearing.
             */
            if vmlimit > 0 {
                /* vmlimit is positive */
                BlockRefTableMarkBlockModified(
                    brtab,
                    &raw const (*xlrec).rlocator,
                    VISIBILITYMAP_FORKNUM,
                    vmlimit - 1,
                );
            }
        }
    }
}

/*
 * Special handling for WAL records with RM_XACT_ID.
 */
unsafe fn SummarizeXactRecord(xlogreader: *mut XLogReaderState, brtab: *mut BlockRefTable) {
    /* the uint8 promoted to int, masked, converted back to uint8 */
    let info: uint8 = (XLogRecGetInfo(xlogreader) as c_int & !XLR_INFO_MASK) as uint8;
    let xact_info: uint8 = (info as c_int & XLOG_XACT_OPMASK) as uint8;

    if xact_info as c_int == XLOG_XACT_COMMIT || xact_info as c_int == XLOG_XACT_COMMIT_PREPARED {
        let xlrec: *mut xl_xact_commit = XLogRecGetData(xlogreader).cast::<xl_xact_commit>();
        let mut parsed = MaybeUninit::<xl_xact_parsed_commit>::uninit();
        let mut i: c_int;

        /*
         * Don't track modified blocks for any relations that were removed on
         * commit.
         */
        ParseCommitRecord(XLogRecGetInfo(xlogreader), xlrec, parsed.as_mut_ptr());
        i = 0;
        while i < (*parsed.as_ptr()).nrels {
            let mut forknum: ForkNumber;

            forknum = 0;
            while forknum <= MAX_FORKNUM {
                if forknum != FSM_FORKNUM {
                    BlockRefTableSetLimitBlock(
                        brtab,
                        (*parsed.as_ptr()).xlocators.offset(i as isize),
                        forknum,
                        0,
                    );
                }
                forknum += 1;
            }
            i += 1;
        }
    } else if xact_info as c_int == XLOG_XACT_ABORT
        || xact_info as c_int == XLOG_XACT_ABORT_PREPARED
    {
        let xlrec: *mut xl_xact_abort = XLogRecGetData(xlogreader).cast::<xl_xact_abort>();
        let mut parsed = MaybeUninit::<xl_xact_parsed_abort>::uninit();
        let mut i: c_int;

        /*
         * Don't track modified blocks for any relations that were removed on
         * abort.
         */
        ParseAbortRecord(XLogRecGetInfo(xlogreader), xlrec, parsed.as_mut_ptr());
        i = 0;
        while i < (*parsed.as_ptr()).nrels {
            let mut forknum: ForkNumber;

            forknum = 0;
            while forknum <= MAX_FORKNUM {
                if forknum != FSM_FORKNUM {
                    BlockRefTableSetLimitBlock(
                        brtab,
                        (*parsed.as_ptr()).xlocators.offset(i as isize),
                        forknum,
                        0,
                    );
                }
                forknum += 1;
            }
            i += 1;
        }
    }
}

/*
 * Special handling for WAL records with RM_XLOG_ID.
 *
 * The return value is true if WAL summarization should stop before this
 * record and false otherwise. When the return value is true,
 * *new_fast_forward indicates whether future processing should be done
 * in fast forward mode (i.e. read WAL without emitting summaries) or not.
 */
unsafe fn SummarizeXlogRecord(
    xlogreader: *mut XLogReaderState,
    new_fast_forward: *mut bool,
) -> bool {
    /* the uint8 promoted to int, masked, converted back to uint8 */
    let info: uint8 = (XLogRecGetInfo(xlogreader) as c_int & !XLR_INFO_MASK) as uint8;
    let record_wal_level: c_int;

    if info as c_int == XLOG_CHECKPOINT_REDO {
        let mut xlrec = MaybeUninit::<xl_checkpoint_redo>::uninit();

        /* Payload is wal_level at the time record was written. */
        memcpy(
            xlrec.as_mut_ptr().cast::<c_void>(),
            XLogRecGetData(xlogreader).cast::<c_void>(),
            size_of::<xl_checkpoint_redo>(),
        );
        record_wal_level = (*xlrec.as_ptr()).wal_level;
    } else if info as c_int == XLOG_CHECKPOINT_SHUTDOWN {
        let mut rec_ckpt = MaybeUninit::<CheckPoint>::uninit();

        /* Extract wal_level at time record was written from payload. */
        memcpy(
            rec_ckpt.as_mut_ptr().cast::<c_void>(),
            XLogRecGetData(xlogreader).cast::<c_void>(),
            size_of::<CheckPoint>(),
        );
        record_wal_level = (*rec_ckpt.as_ptr()).wal_level;
    } else if info as c_int == XLOG_PARAMETER_CHANGE {
        let mut xlrec = MaybeUninit::<xl_parameter_change>::uninit();

        /* Extract wal_level at time record was written from payload. */
        memcpy(
            xlrec.as_mut_ptr().cast::<c_void>(),
            XLogRecGetData(xlogreader).cast::<c_void>(),
            size_of::<xl_parameter_change>(),
        );
        record_wal_level = (*xlrec.as_ptr()).wal_level;
    } else if info as c_int == XLOG_END_OF_RECOVERY {
        let mut xlrec = MaybeUninit::<xl_end_of_recovery>::uninit();

        /* Extract wal_level at time record was written from payload. */
        memcpy(
            xlrec.as_mut_ptr().cast::<c_void>(),
            XLogRecGetData(xlogreader).cast::<c_void>(),
            size_of::<xl_end_of_recovery>(),
        );
        record_wal_level = (*xlrec.as_ptr()).wal_level;
    } else {
        /* No special handling required. Return false. */
        return false;
    }

    /*
     * Redo can only begin at an XLOG_CHECKPOINT_REDO or
     * XLOG_CHECKPOINT_SHUTDOWN record, so we want WAL summarization to begin
     * at those points. Hence, when those records are encountered, return
     * true, so that we stop just before summarizing either of those records.
     *
     * We also reach here if we just saw XLOG_END_OF_RECOVERY or
     * XLOG_PARAMETER_CHANGE. These are not places where recovery can start,
     * but they're still relevant here. A new timeline can begin with
     * XLOG_END_OF_RECOVERY, so we need to confirm the WAL level at that
     * point; and a restart can provoke XLOG_PARAMETER_CHANGE after an
     * intervening change to postgresql.conf, which might force us to stop
     * summarizing.
     */
    /* the int compared with the enumerator */
    *new_fast_forward = record_wal_level == WAL_LEVEL_MINIMAL as c_int;
    true
}

/*
 * Similar to wal_segment_open, but checks for a file on any descendant timelines
 * known to us if no file is found on the requested timeline.
 */
unsafe extern "C" fn summarizer_wal_segment_open(
    state: *mut XLogReaderState,
    nextSegNo: XLogSegNo,
    tli_p: *mut TimeLineID,
) {
    pg_func!(summarizer_wal_segment_open);
    let private_data: *mut SummarizerReadLocalXLogPrivate = (*state)
        .private_data
        .cast::<SummarizerReadLocalXLogPrivate>(
    );
    let mut count: c_int = 0;
    let mut tli: TimeLineID = *tli_p;
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize]; /* uninitialized in the C */

    loop {
        XLogFilePath(
            path.as_mut_ptr(),
            tli,
            nextSegNo,
            (*state).segcxt.ws_segsize,
        );
        (*state).seg.ws_file = BasicOpenFile(path.as_ptr(), O_RDONLY | PG_BINARY);
        if (*state).seg.ws_file >= 0 {
            *tli_p = tli;
            return;
        }

        /*
         * If the error is anything other than file-not-found, complain at
         * once.
         */
        if *errno() != ENOENT {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not open file \"%s\": %m", path.as_ptr())
            );
        }

        /* Try other timelines, if any remain. */
        if count >= (*private_data).num_descendant_tlis {
            break;
        }
        tli = *(*private_data).descendant_tlis.offset(count as isize);
        /* count is below num_descendant_tlis */
        count += 1;
    }

    /* Complain about the originally requested filename. */
    XLogFilePath(
        path.as_mut_ptr(),
        *tli_p,
        nextSegNo,
        (*state).segcxt.ws_segsize,
    );
    ereport!(
        ERROR,
        errcode_for_file_access(),
        errmsg!(
            "requested WAL segment %s has already been removed",
            path.as_ptr()
        )
    );
}

/*
 * Similar to read_local_xlog_page, but limited to read from one particular
 * timeline. If the end of WAL is reached, it will wait for more if reading
 * from the current timeline, or give up if reading from a historic timeline.
 * In the latter case, it will also set private_data->end_of_wal = true.
 *
 * Caller must set private_data->tli to the TLI of interest,
 * private_data->read_upto to the lowest LSN that is not known to be safe
 * to read on that timeline, and private_data->historic to true if and only
 * if the timeline is not the current timeline. This function will update
 * private_data->read_upto and private_data->historic if more WAL appears
 * on the current timeline or if the current timeline becomes historic.
 */
unsafe extern "C" fn summarizer_read_local_xlog_page(
    state: *mut XLogReaderState,
    targetPagePtr: XLogRecPtr,
    reqLen: c_int,
    _targetRecPtr: XLogRecPtr,
    cur_page: *mut c_char,
) -> c_int {
    pg_func!(summarizer_read_local_xlog_page);
    let count: c_int;
    let mut errinfo = MaybeUninit::<WALReadError>::uninit();
    let private_data: *mut SummarizerReadLocalXLogPrivate;

    ProcessWalSummarizerInterrupts();

    private_data = (*state)
        .private_data
        .cast::<SummarizerReadLocalXLogPrivate>();

    loop {
        /* XLOG_BLCKSZ and reqLen (ints) are converted to XLogRecPtr; the
         * sums wrap in uint64 */
        if targetPagePtr.wrapping_add(XLOG_BLCKSZ as XLogRecPtr) <= (*private_data).read_upto {
            /*
             * more than one block available; read only that block, have
             * caller come back if they need more.
             */
            count = XLOG_BLCKSZ;
            break;
        } else if targetPagePtr.wrapping_add(reqLen as XLogRecPtr) > (*private_data).read_upto {
            /* We don't seem to have enough data. */
            if (*private_data).historic {
                /*
                 * This is a historic timeline, so there will never be any
                 * more data than we have currently.
                 */
                (*private_data).end_of_wal = true;
                return -1;
            } else {
                let latest_lsn: XLogRecPtr;
                let mut latest_tli: TimeLineID = 0; /* uninitialized in the C */

                /*
                 * This is - or at least was up until very recently - the
                 * current timeline, so more data might show up.  Delay here
                 * so we don't tight-loop.
                 */
                ProcessWalSummarizerInterrupts();
                summarizer_wait_for_wal();

                /* Recheck end-of-WAL. */
                latest_lsn = GetLatestLSN(&raw mut latest_tli);
                if (*private_data).tli == latest_tli {
                    /* Still the current timeline, update max LSN. */
                    Assert!(latest_lsn >= (*private_data).read_upto);
                    (*private_data).read_upto = latest_lsn;
                } else {
                    let tles: *mut List = readTimeLineHistory(latest_tli);
                    let switchpoint: XLogRecPtr;

                    /*
                     * The timeline we're scanning is no longer the latest
                     * one. Figure out when it ended.
                     */
                    (*private_data).historic = true;
                    switchpoint = tliSwitchPoint((*private_data).tli, tles, null_mut());

                    /*
                     * Allow reads up to exactly the switch point.
                     *
                     * It's possible that this will cause read_upto to move
                     * backwards, because we might have been promoted before
                     * reaching the end of the previous timeline. In that
                     * case, the next loop iteration will likely conclude that
                     * we've reached end of WAL.
                     */
                    (*private_data).read_upto = switchpoint;

                    /* Debugging output. */
                    ereport!(
                        DEBUG1,
                        errmsg_internal!(
                            "timeline %u became historic, can read up to %X/%08X",
                            (*private_data).tli,
                            /* LSN_FORMAT_ARGS(private_data->read_upto) */
                            ((*private_data).read_upto >> 32) as uint32,
                            (*private_data).read_upto as uint32
                        )
                    );
                }

                /* Go around and try again. */
            }
        } else {
            /* enough bytes available to satisfy the request */
            /* the uint64 difference converted to int */
            count = (*private_data).read_upto.wrapping_sub(targetPagePtr) as c_int;
            break;
        }
    }

    /* the int converted to Size */
    if !WALRead(
        state,
        cur_page,
        targetPagePtr,
        count as Size,
        (*private_data).tli,
        errinfo.as_mut_ptr(),
    ) {
        WALReadRaiseError(errinfo.as_mut_ptr());
    }

    /* Track that we read a page, for sleep time calculation. */
    pages_read_since_last_sleep = pages_read_since_last_sleep.wrapping_add(1);

    /* number of valid bytes in the buffer */
    count
}

/*
 * Sleep for long enough that we believe it's likely that more WAL will
 * be available afterwards.
 */
unsafe fn summarizer_wait_for_wal() {
    /* (Port: sleep_quanta stays between 1 and MAX_SLEEP_QUANTA, which bounds
     * the plain arithmetic on it below.) */
    if pages_read_since_last_sleep == 0 {
        /*
         * No pages were read since the last sleep, so double the sleep time,
         * but not beyond the maximum allowable value.
         */
        /* the int MAX_SLEEP_QUANTA converted to long */
        sleep_quanta = Min(sleep_quanta * 2, MAX_SLEEP_QUANTA as c_long);
    } else if pages_read_since_last_sleep > 1 {
        /*
         * Multiple pages were read since the last sleep, so reduce the sleep
         * time.
         *
         * A large burst of activity should be able to quickly reduce the
         * sleep time to the minimum, but we don't want a handful of extra WAL
         * records to provoke a strong reaction. We choose to reduce the sleep
         * time by 1 quantum for each page read beyond the first, which is a
         * fairly arbitrary way of trying to be reactive without overreacting.
         */
        if pages_read_since_last_sleep > sleep_quanta - 1 {
            sleep_quanta = 1;
        } else {
            sleep_quanta -= pages_read_since_last_sleep;
        }
    }

    /* Report pending statistics to the cumulative stats system. */
    pgstat_report_wal(false);

    /* OK, now sleep. */
    let _ = WaitLatch(
        MyLatch,
        WL_LATCH_SET | WL_TIMEOUT | WL_EXIT_ON_PM_DEATH,
        /* the int MS_PER_SLEEP_QUANTUM converted to long */
        sleep_quanta * MS_PER_SLEEP_QUANTUM as c_long,
        WAIT_EVENT_WAL_SUMMARIZER_WAL as uint32,
    );
    ResetLatch(MyLatch);

    /* Reset count of pages read. */
    pages_read_since_last_sleep = 0;
}

/*
 * Remove WAL summaries whose mtimes are older than wal_summary_keep_time.
 */
unsafe fn MaybeRemoveOldWalSummaries() {
    let redo_pointer: XLogRecPtr = GetRedoRecPtr();
    let mut wslist: *mut List;
    let cutoff_time: time_t;

    /* If WAL summary removal is disabled, don't do anything. */
    if wal_summary_keep_time == 0 {
        return;
    }

    /*
     * If the redo pointer has not advanced, don't do anything.
     *
     * This has the effect that we only try to remove old WAL summary files
     * once per checkpoint cycle.
     */
    if redo_pointer == redo_pointer_at_last_summary_removal {
        return;
    }
    redo_pointer_at_last_summary_removal = redo_pointer;

    /*
     * Files should only be removed if the last modification time precedes the
     * cutoff time we compute here.
     */
    /* the product in int, converted to time_t for the subtraction */
    cutoff_time = time(null_mut())
        .wrapping_sub(wal_summary_keep_time.wrapping_mul(SECS_PER_MINUTE) as time_t);

    /* Get all the summaries that currently exist. */
    wslist = GetWalSummaries(
        0,
        InvalidXLogRecPtr as XLogRecPtr,
        InvalidXLogRecPtr as XLogRecPtr,
    );

    /* Loop until all summaries have been considered for removal. */
    while !wslist.is_null() {
        let mut lc: *mut ListCell;
        let oldest_segno: XLogSegNo;
        let mut oldest_lsn: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
        let selected_tli: TimeLineID;

        ProcessWalSummarizerInterrupts();

        /*
         * Pick a timeline for which some summary files still exist on disk,
         * and find the oldest LSN that still exists on disk for that
         * timeline.
         */
        selected_tli = (*(*linitial(wslist)).cast::<WalSummaryFile>()).tli;
        oldest_segno = XLogGetOldestSegno(selected_tli);
        if oldest_segno != 0 {
            XLogSegNoOffsetToRecPtr(oldest_segno, 0, wal_segment_size, &raw mut oldest_lsn);
        }

        /* Consider each WAL file on the selected timeline in turn. */
        foreach!(lc, wslist, lc__state, {
            let ws: *mut WalSummaryFile = (*lfirst(lc)).cast::<WalSummaryFile>();

            ProcessWalSummarizerInterrupts();

            /* If it's not on this timeline, it's not time to consider it. */
            if selected_tli != (*ws).tli {
                continue;
            }

            /*
             * If the WAL doesn't exist any more, we can remove it if the file
             * modification time is old enough.
             */
            if !XLogRecPtrIsValid(oldest_lsn) || (*ws).end_lsn <= oldest_lsn {
                RemoveWalSummaryIfOlderThan(ws, cutoff_time);
            }

            /*
             * Whether we removed the file or not, we need not consider it
             * again.
             */
            wslist = foreach_delete_current!(wslist, lc__state);
            pfree(ws.cast::<c_void>());
        });
    }
}
