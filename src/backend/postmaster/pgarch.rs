/*-------------------------------------------------------------------------
 *
 * pgarch.rs
 *
 *	PostgreSQL WAL archiver
 *
 *	All functions relating to archiver are included here
 *
 *	- All functions executed by archiver process
 *
 *	- archiver is forked from postmaster, and the two
 *	processes then communicate using signals. All functions
 *	executed by postmaster are included in this file.
 *
 *	Initial author: Simon Riggs		simon@2ndquadrant.com
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/postmaster/pgarch.rs
 *
 * Ported from pgarch.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * ready_to_stop is volatile sig_atomic_t in the C, because a signal handler
 * sets it, and so is ShutdownRequestPending (interrupt.c): every access is a
 * read_volatile or a write_volatile.
 *
 * The sigsetjmp() block of pgarch_archiveXlog is sigsetjmp_if_else()
 * (port/RULES.md, section 7).  ret is written by both its blocks and read
 * after it, so both reach it through ret_p.
 *
 * The C pastes XLOGDIR into three formats; they are written out in full
 * and checked against XLOGDIR below.
 *
 * arch_files->arch_files[] and arch_filenames[] are addressed through
 * arch_files_at() and arch_filenames_at(), which compute the element's
 * address as the C does, without a bounds check.
 */

use core::ffi::*;
use core::mem::{MaybeUninit, offset_of, size_of, size_of_val, transmute};
use core::ptr::{null_mut, read_volatile, write_volatile};

use pg_sys::libc::{ENOENT, errno, memcpy, strcmp, strcpy, strlen, strspn};
use pg_sys::*;

pg_check_decl!(PgArchCanRestart());
pg_check_decl!(PgArchiverMain(_, _));
pg_check_decl!(PgArchWakeup());
pg_check_decl!(PgArchForceDirScan());

/* the XLOGDIR pasted into the formats below */
const _: () = assert!(matches!(XLOGDIR.to_bytes(), b"pg_wal"));

/* ----------
 * Timer definitions.
 * ----------
 */
const PGARCH_AUTOWAKE_INTERVAL: c_int = 60; /* How often to force a poll of the
 * archive status directory; in seconds. */
const PGARCH_RESTART_INTERVAL: c_int = 10; /* How often to attempt to restart a
 * failed archiver; in seconds. */

/*
 * Maximum number of retries allowed when attempting to archive a WAL
 * file.
 */
const NUM_ARCHIVE_RETRIES: c_int = 3;

/*
 * Maximum number of retries allowed when attempting to remove an
 * orphan archive status file.
 */
const NUM_ORPHAN_CLEANUP_RETRIES: c_int = 3;

/*
 * Maximum number of .ready files to gather per directory scan.
 */
const NUM_FILES_PER_DIRECTORY_SCAN: c_int = 64;

/* Shared memory area for archiver process */
#[repr(C)]
struct PgArchData {
    pgprocno: c_int, /* proc number of archiver process */

    /*
     * Forces a directory scan in pgarch_readyXlog().
     */
    force_dir_scan: pg_atomic_uint32,
}

/* the layout of the C's struct (checked against the C with offsetof) */
const _: () = assert!(size_of::<PgArchData>() == 8);
const _: () = assert!(offset_of!(PgArchData, pgprocno) == 0);
const _: () = assert!(offset_of!(PgArchData, force_dir_scan) == 4);

#[unsafe(no_mangle)]
pub static mut XLogArchiveLibrary: *mut c_char = c"".as_ptr().cast_mut();
#[unsafe(no_mangle)]
pub static mut arch_module_check_errdetail_string: *mut c_char = null_mut();

/* XLogArchiveLibrary and arch_module_check_errdetail_string have the types
 * postmaster/pgarch.h and archive/archive_module.h declare */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut *mut c_char; 2] = [
            &raw mut pg_sys::XLogArchiveLibrary,
            &raw mut XLogArchiveLibrary,
        ];
        let _: [*mut *mut c_char; 2] = [
            &raw mut pg_sys::arch_module_check_errdetail_string,
            &raw mut arch_module_check_errdetail_string,
        ];
    }
};

/* ----------
 * Local data
 * ----------
 */
static mut last_sigterm_time: time_t = 0;
static mut PgArch: *mut PgArchData = null_mut();
static mut ArchiveCallbacks: *const ArchiveModuleCallbacks = core::ptr::null();
static mut archive_module_state: *mut ArchiveModuleState = null_mut();
static mut archive_context: MemoryContext = null_mut();

/*
 * Stuff for tracking multiple files to archive from each scan of
 * archive_status.  Minimizing the number of directory scans when there are
 * many files to archive can significantly improve archival rate.
 *
 * arch_heap is a max-heap that is used during the directory scan to track
 * the highest-priority files to archive.  After the directory scan
 * completes, the file names are stored in ascending order of priority in
 * arch_files.  pgarch_readyXlog() returns files from arch_files until it
 * is empty, at which point another directory scan must be performed.
 *
 * We only need this data in the archiver process, so make it a palloc'd
 * struct rather than a bunch of static arrays.
 */
#[repr(C)]
struct arch_files_state {
    arch_heap: *mut binaryheap,
    arch_files_size: c_int, /* number of live entries in arch_files[] */
    arch_files: [*mut c_char; NUM_FILES_PER_DIRECTORY_SCAN as usize],
    /* buffers underlying heap, and later arch_files[], entries: */
    arch_filenames: [[c_char; MAX_XFN_CHARS as usize + 1]; NUM_FILES_PER_DIRECTORY_SCAN as usize],
}

/* the layout of the C's struct (checked against the C with offsetof) */
const _: () = assert!(size_of::<arch_files_state>() == 3152);
const _: () = assert!(offset_of!(arch_files_state, arch_heap) == 0);
const _: () = assert!(offset_of!(arch_files_state, arch_files_size) == 8);
const _: () = assert!(offset_of!(arch_files_state, arch_files) == 16);
const _: () = assert!(offset_of!(arch_files_state, arch_filenames) == 528);

static mut arch_files: *mut arch_files_state = null_mut();

/* &arch_files->arch_files[i] */
#[inline(always)]
unsafe fn arch_files_at(i: c_int) -> *mut *mut c_char {
    (&raw mut (*arch_files).arch_files)
        .cast::<*mut c_char>()
        .offset(i as isize)
}

/* arch_files->arch_filenames[i], as a char * */
#[inline(always)]
unsafe fn arch_filenames_at(i: c_int) -> *mut c_char {
    (&raw mut (*arch_files).arch_filenames)
        .cast::<[c_char; MAX_XFN_CHARS as usize + 1]>()
        .offset(i as isize)
        .cast::<c_char>()
}

/*
 * Flags set by interrupt handlers for later service in the main loop.
 */
static mut ready_to_stop: sig_atomic_t = false as sig_atomic_t;

/* ----------
 * Local function forward declarations
 * ----------
 */
/*
 * static void pgarch_waken_stop(SIGNAL_ARGS);
 * static void pgarch_MainLoop(void);
 * static void pgarch_ArchiverCopyLoop(void);
 * static bool pgarch_archiveXlog(char *xlog);
 * static bool pgarch_readyXlog(char *xlog);
 * static void pgarch_archiveDone(char *xlog);
 * static void pgarch_die(int code, Datum arg);
 * static void ProcessPgArchInterrupts(void);
 * static int	ready_file_comparator(Datum a, Datum b, void *arg);
 * static void LoadArchiveLibrary(void);
 * static void pgarch_call_module_shutdown_cb(int code, Datum arg);
 *
 * static void PgArchShmemRequest(void *arg);
 * static void PgArchShmemInit(void *arg);
 */

#[unsafe(no_mangle)]
pub static PgArchShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(PgArchShmemRequest),
    init_fn: Some(PgArchShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* PgArchShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::PgArchShmemCallbacks,
            &raw const PgArchShmemCallbacks,
        ];
    }
};

/* Register shared memory space needed by the archiver */
unsafe extern "C" fn PgArchShmemRequest(_arg: *mut c_void) {
    /* the size_t is converted to the field's ssize_t */
    ShmemRequestStruct!(
        name: c"Archiver Data".as_ptr(),
        size: size_of::<PgArchData>() as isize,
        ptr: (&raw mut PgArch).cast::<*mut c_void>(),
    );
}

/* Initialize archiver-related shared memory */
unsafe extern "C" fn PgArchShmemInit(_arg: *mut c_void) {
    MemSet(PgArch, 0, size_of::<PgArchData>());
    (*PgArch).pgprocno = INVALID_PROC_NUMBER;
    pg_atomic_init_u32(&raw mut (*PgArch).force_dir_scan, 0);
}

/*
 * PgArchCanRestart
 *
 * Return true, indicating archiver is allowed to restart, if enough time has
 * passed since it was last launched to reach PGARCH_RESTART_INTERVAL.
 * Otherwise return false.
 *
 * This is a safety valve to protect against continuous respawn attempts if the
 * archiver is dying immediately at launch. Note that since we will retry to
 * launch the archiver from the postmaster main loop, we will get another
 * chance later.
 */
/* PgArchCanRestart()'s static time_t last_pgarch_start_time = 0; */
static mut last_pgarch_start_time: time_t = 0;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn PgArchCanRestart() -> bool {
    let curtime: time_t = time(null_mut());

    /*
     * If first time through, or time somehow went backwards, always update
     * last_pgarch_start_time to match the current clock and allow archiver
     * start.  Otherwise allow it only once enough time has elapsed.
     */
    if last_pgarch_start_time == 0
        || curtime < last_pgarch_start_time
        || curtime.wrapping_sub(last_pgarch_start_time) >= PGARCH_RESTART_INTERVAL as time_t
    {
        last_pgarch_start_time = curtime;
        return true;
    }
    false
}

/* Main entry point for archiver process */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PgArchiverMain(_startup_data: *const c_void, startup_data_len: usize) {
    Assert!(startup_data_len == 0);

    AuxiliaryProcessMainCommon();

    /*
     * Ignore all signals usually bound to some action in the postmaster,
     * except for SIGHUP, SIGTERM, SIGUSR1, SIGUSR2, and SIGQUIT.
     */
    pqsignal(SIGHUP, Some(SignalHandlerForConfigReload));
    pqsignal(SIGINT, PG_SIG_IGN());
    pqsignal(SIGTERM, Some(SignalHandlerForShutdownRequest));
    /* SIGQUIT handler was already set up by InitPostmasterChild */
    pqsignal(SIGALRM, PG_SIG_IGN());
    pqsignal(SIGPIPE, PG_SIG_IGN());
    pqsignal(SIGUSR1, Some(procsignal_sigusr1_handler));
    pqsignal(SIGUSR2, Some(pgarch_waken_stop));

    /* Reset some signals that are accepted by postmaster but not here */
    pqsignal(SIGCHLD, PG_SIG_DFL());

    /* Unblock signals (they were blocked when the postmaster forked us) */
    sigprocmask(SIG_SETMASK, &raw const UnBlockSig, null_mut());

    /* We shouldn't be launched unnecessarily. */
    Assert!(XLogArchivingActive());

    /* Arrange to clean up at archiver exit */
    on_shmem_exit(Some(pgarch_die), 0 as Datum);

    /*
     * Advertise our proc number so that backends can use our latch to wake us
     * up while we're sleeping.
     */
    (*PgArch).pgprocno = MyProcNumber;

    /* Create workspace for pgarch_readyXlog() */
    arch_files = palloc_object::<arch_files_state>();
    (*arch_files).arch_files_size = 0;

    /* Initialize our max-heap for prioritizing files to archive. */
    (*arch_files).arch_heap = binaryheap_allocate(
        NUM_FILES_PER_DIRECTORY_SCAN,
        Some(ready_file_comparator),
        null_mut(),
    );

    /* Initialize our memory context. */
    archive_context = AllocSetContextCreate(
        TopMemoryContext,
        c"archiver",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    /* Load the archive_library. */
    LoadArchiveLibrary();

    pgarch_MainLoop();

    proc_exit(0);
}

/*
 * Wake up the archiver
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PgArchWakeup() {
    let arch_pgprocno: c_int = (*PgArch).pgprocno;

    /*
     * We don't acquire ProcArrayLock here.  It's actually fine because
     * procLatch isn't ever freed, so we just can potentially set the wrong
     * process' (or no process') latch.  Even in that case the archiver will
     * be relaunched shortly and will start archiving.
     */
    if arch_pgprocno != INVALID_PROC_NUMBER {
        SetLatch(&raw mut (*GetPGProcByNumber(arch_pgprocno)).procLatch);
    }
}

/* SIGUSR2 signal handler for archiver process */
unsafe extern "C" fn pgarch_waken_stop(
    _postgres_signal_arg: c_int,
    _pg_siginfo: *const pg_signal_info,
) {
    /* set flag to do a final cycle and shut down afterwards */
    write_volatile(&raw mut ready_to_stop, true as sig_atomic_t);
    SetLatch(MyLatch);
}

/*
 * pgarch_MainLoop
 *
 * Main loop for archiver
 */
unsafe fn pgarch_MainLoop() {
    let mut time_to_stop: bool;

    /*
     * There shouldn't be anything for the archiver to do except to wait for a
     * signal ... however, the archiver exists to protect our data, so it
     * wakes up occasionally to allow itself to be proactive.
     */
    /* do { ... } while (!time_to_stop); */
    loop {
        ResetLatch(MyLatch);

        /* When we get SIGUSR2, we do one more archive cycle, then exit */
        time_to_stop = read_volatile(&raw const ready_to_stop) != 0;

        /* Check for barrier events and config update */
        ProcessPgArchInterrupts();

        /*
         * If we've gotten SIGTERM, we normally just sit and do nothing until
         * SIGUSR2 arrives.  However, that means a random SIGTERM would
         * disable archiving indefinitely, which doesn't seem like a good
         * idea.  If more than 60 seconds pass since SIGTERM, exit anyway, so
         * that the postmaster can start a new archiver if needed.  Also exit
         * if time unexpectedly goes backward.
         */
        if read_volatile(&raw const ShutdownRequestPending) != 0 {
            let curtime: time_t = time(null_mut());

            if last_sigterm_time == 0 {
                last_sigterm_time = curtime;
            } else if curtime < last_sigterm_time || curtime.wrapping_sub(last_sigterm_time) >= 60 {
                break;
            }
        }

        /* Do what we're here for */
        pgarch_ArchiverCopyLoop();

        /*
         * Sleep until a signal is received, or until a poll is forced by
         * PGARCH_AUTOWAKE_INTERVAL, or until postmaster dies.
         */
        if !time_to_stop {
            /* Don't wait during last iteration */
            let rc: c_int;

            rc = WaitLatch(
                MyLatch,
                WL_LATCH_SET | WL_TIMEOUT | WL_POSTMASTER_DEATH,
                /* a constant: 60 * 1000L */
                PGARCH_AUTOWAKE_INTERVAL as c_long * 1000,
                WAIT_EVENT_ARCHIVER_MAIN as uint32,
            );
            if (rc & WL_POSTMASTER_DEATH) != 0 {
                time_to_stop = true;
            }
        }

        /*
         * The archiver quits either when the postmaster dies (not expected)
         * or after completing one more archiving cycle after receiving
         * SIGUSR2.
         */
        if time_to_stop {
            break;
        }
    }
}

/*
 * pgarch_ArchiverCopyLoop
 *
 * Archives all outstanding xlogs then returns
 */
unsafe fn pgarch_ArchiverCopyLoop() {
    pg_func!(pgarch_ArchiverCopyLoop);
    let mut xlog: [c_char; MAX_XFN_CHARS as usize + 1] = [0; MAX_XFN_CHARS as usize + 1];

    /* force directory scan in the first call to pgarch_readyXlog() */
    (*arch_files).arch_files_size = 0;

    /*
     * loop through all xlogs with archive_status of .ready and archive
     * them...mostly we expect this to be a single file, though it is possible
     * some backend will add files onto the list of those that need archiving
     * while we are still copying earlier archives
     */
    while pgarch_readyXlog(xlog.as_mut_ptr()) {
        let mut failures: c_int = 0;
        let mut failures_orphan: c_int = 0;

        loop {
            let mut stat_buf = MaybeUninit::<stat>::uninit();
            let mut pathname: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

            /*
             * Do not initiate any more archive commands after receiving
             * SIGTERM, nor after the postmaster has died unexpectedly. The
             * first condition is to try to keep from having init SIGKILL the
             * command, and the second is to avoid conflicts with another
             * archiver spawned by a newer postmaster.
             */
            if read_volatile(&raw const ShutdownRequestPending) != 0 || !PostmasterIsAlive() {
                return;
            }

            /*
             * Check for barrier events and config update.  This is so that
             * we'll adopt a new setting for archive_command as soon as
             * possible, even if there is a backlog of files to be archived.
             */
            ProcessPgArchInterrupts();

            /* Reset variables that might be set by the callback */
            arch_module_check_errdetail_string = null_mut();

            /* can't do anything if not configured ... */
            if (*ArchiveCallbacks).check_configured_cb.is_some()
                && !(*ArchiveCallbacks).check_configured_cb.unwrap_unchecked()(archive_module_state)
            {
                /* arch_module_check_errdetail_string ?
                 *     errdetail_internal("%s", arch_module_check_errdetail_string) : 0 */
                if !arch_module_check_errdetail_string.is_null() {
                    ereport!(
                        WARNING,
                        errmsg!("\"archive_mode\" enabled, yet archiving is not configured"),
                        errdetail_internal!("%s", arch_module_check_errdetail_string)
                    );
                } else {
                    ereport!(
                        WARNING,
                        errmsg!("\"archive_mode\" enabled, yet archiving is not configured")
                    );
                }
                return;
            }

            /*
             * Since archive status files are not removed in a durable manner,
             * a system crash could leave behind .ready files for WAL segments
             * that have already been recycled or removed.  In this case,
             * simply remove the orphan status file and move on.  unlink() is
             * used here as even on subsequent crashes the same orphan files
             * would get removed, so there is no need to worry about
             * durability.
             */
            snprintf!(
                pathname.as_mut_ptr(),
                MAXPGPATH as usize,
                "pg_wal/%s",
                xlog.as_ptr()
            );
            if stat(pathname.as_ptr(), stat_buf.as_mut_ptr()) != 0 && *errno() == ENOENT {
                let mut xlogready: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

                StatusFilePath(xlogready.as_mut_ptr(), xlog.as_ptr(), c".ready".as_ptr());
                if unlink(xlogready.as_ptr()) == 0 {
                    ereport!(
                        WARNING,
                        errmsg!(
                            "removed orphan archive status file \"%s\"",
                            xlogready.as_ptr()
                        )
                    );

                    /* leave loop and move to the next status file */
                    break;
                }

                /* at most NUM_ORPHAN_CLEANUP_RETRIES: no overflow */
                failures_orphan += 1;
                if failures_orphan >= NUM_ORPHAN_CLEANUP_RETRIES {
                    ereport!(
                        WARNING,
                        errmsg!(
                            "removal of orphan archive status file \"%s\" failed too many times, will try again later",
                            xlogready.as_ptr()
                        )
                    );

                    /* give up cleanup of orphan status files */
                    return;
                }

                /* wait a bit before retrying */
                pg_usleep(1000000 as c_long);
                continue;
            }

            if pgarch_archiveXlog(xlog.as_mut_ptr()) {
                /* successful */
                pgarch_archiveDone(xlog.as_mut_ptr());

                /*
                 * Tell the cumulative stats system about the WAL file that we
                 * successfully archived
                 */
                pgstat_report_archiver(xlog.as_ptr(), false);

                break; /* out of inner retry loop */
            } else {
                /*
                 * Tell the cumulative stats system about the WAL file that we
                 * failed to archive
                 */
                pgstat_report_archiver(xlog.as_ptr(), true);

                /* at most NUM_ARCHIVE_RETRIES: no overflow */
                failures += 1;
                if failures >= NUM_ARCHIVE_RETRIES {
                    ereport!(
                        WARNING,
                        errmsg!(
                            "archiving write-ahead log file \"%s\" failed too many times, will try again later",
                            xlog.as_ptr()
                        )
                    );
                    return; /* give up archiving for now */
                }
                pg_usleep(1000000 as c_long); /* wait a bit before retrying */
            }
        }
    }
}

/*
 * pgarch_archiveXlog
 *
 * Invokes archive_file_cb to copy one archive file to wherever it should go
 *
 * Returns true if successful
 */
unsafe fn pgarch_archiveXlog(xlog: *mut c_char) -> bool {
    /* sigjmp_buf local_sigjmp_buf: in sigsetjmp_if_else() */
    let oldcontext: MemoryContext;
    let mut pathname: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut activitymsg: [c_char; MAXFNAMELEN as usize + 16] = [0; MAXFNAMELEN as usize + 16];
    let mut ret: bool = false; /* uninitialized in the C */
    let ret_p: *mut bool = &raw mut ret;

    snprintf!(pathname.as_mut_ptr(), MAXPGPATH as usize, "pg_wal/%s", xlog);

    /* Report archive activity in PS display */
    snprintf!(
        activitymsg.as_mut_ptr(),
        size_of_val(&activitymsg),
        "archiving %s",
        xlog
    );
    set_ps_display(activitymsg.as_ptr());

    oldcontext = MemoryContextSwitchTo(archive_context);

    /*
     * Since the archiver operates at the bottom of the exception stack,
     * ERRORs turn into FATALs and cause the archiver process to restart.
     * However, using ereport(ERROR, ...) when there are problems is easy to
     * code and maintain.  Therefore, we create our own exception handler to
     * catch ERRORs and return false instead of restarting the archiver
     * whenever there is a failure.
     *
     * We assume ERRORs from the archiving callback are the most common
     * exceptions experienced by the archiver, so we opt to handle exceptions
     * here instead of PgArchiverMain() to avoid reinitializing the archiver
     * too frequently.  We could instead add a sigsetjmp() block to
     * PgArchiverMain() and use PG_TRY/PG_CATCH here, but the extra code to
     * avoid the odd archiver restart doesn't seem worth it.
     */
    sigsetjmp_if_else(
        || {
            /* Since not using PG_TRY, must reset error stack by hand */
            error_context_stack = null_mut();

            /* Prevent interrupts while cleaning up */
            HOLD_INTERRUPTS();

            /* Report the error to the server log. */
            EmitErrorReport();

            /*
             * Try to clean up anything the archive module left behind.  We try to
             * cover anything that an archive module could conceivably have left
             * behind, but it is of course possible that modules could be doing
             * unexpected things that require additional cleanup.  Module authors
             * should be sure to do any extra required cleanup in a PG_CATCH block
             * within the archiving callback, and they are encouraged to notify
             * the pgsql-hackers mailing list so that we can add it here.
             */
            disable_all_timeouts(false);
            LWLockReleaseAll();
            ConditionVariableCancelSleep();
            pgstat_report_wait_end();
            pgaio_error_cleanup();
            ReleaseAuxProcessResources(false);
            AtEOXact_Files(false);
            AtEOXact_HashTables(false);

            /*
             * Return to the original memory context and clear ErrorContext for
             * next time.
             */
            MemoryContextSwitchTo(oldcontext);
            FlushErrorState();

            /* Flush any leaked data */
            MemoryContextReset(archive_context);

            /* Remove our exception handler */
            PG_exception_stack = null_mut();

            /* Now we can allow interrupts again */
            RESUME_INTERRUPTS();

            /* Report failure so that the archiver retries this file */
            *ret_p = false;
        },
        || {
            /* Enable our exception handler */
            /* PG_exception_stack = &local_sigjmp_buf; (sigsetjmp_if_else's) */

            /* Archive the file! */
            *ret_p = (*ArchiveCallbacks).archive_file_cb.unwrap_unchecked()(
                archive_module_state,
                xlog,
                pathname.as_ptr(),
            );

            /* Remove our exception handler */
            PG_exception_stack = null_mut();

            /* Reset our memory context and switch back to the original one */
            MemoryContextSwitchTo(oldcontext);
            MemoryContextReset(archive_context);
        },
    );

    if ret {
        snprintf!(
            activitymsg.as_mut_ptr(),
            size_of_val(&activitymsg),
            "last was %s",
            xlog
        );
    } else {
        snprintf!(
            activitymsg.as_mut_ptr(),
            size_of_val(&activitymsg),
            "failed on %s",
            xlog
        );
    }
    set_ps_display(activitymsg.as_ptr());

    ret
}

/*
 * pgarch_readyXlog
 *
 * Return name of the oldest xlog file that has not yet been archived.
 * No notification is set that file archiving is now in progress, so
 * this would need to be extended if multiple concurrent archival
 * tasks were created. If a failure occurs, we will completely
 * re-copy the file at the next available opportunity.
 *
 * It is important that we return the oldest, so that we archive xlogs
 * in order that they were written, for two reasons:
 * 1) to maintain the sequential chain of xlogs required for recovery
 * 2) because the oldest ones will sooner become candidates for
 * recycling at time of checkpoint
 *
 * NOTE: the "oldest" comparison will consider any .history file to be older
 * than any other file except another .history file.  Segments on a timeline
 * with a smaller ID will be older than all segments on a timeline with a
 * larger ID; the net result being that past timelines are given higher
 * priority for archiving.  This seems okay, or at least not obviously worth
 * changing.
 */
unsafe fn pgarch_readyXlog(xlog: *mut c_char) -> bool {
    pg_func!(pgarch_readyXlog);
    let mut XLogArchiveStatusDir: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let rldir: *mut DIR;
    let mut rlde: *mut dirent;

    /*
     * If a directory scan was requested, clear the stored file names and
     * proceed.
     */
    if pg_atomic_exchange_u32(&raw mut (*PgArch).force_dir_scan, 0) == 1 {
        (*arch_files).arch_files_size = 0;
    }

    /*
     * If we still have stored file names from the previous directory scan,
     * try to return one of those.  We check to make sure the status file is
     * still present, as the archive_command for a previous file may have
     * already marked it done.
     */
    while (*arch_files).arch_files_size > 0 {
        let mut st = MaybeUninit::<stat>::uninit();
        let mut status_file: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
        let arch_file: *mut c_char;

        /* above zero: no overflow */
        (*arch_files).arch_files_size -= 1;
        arch_file = *arch_files_at((*arch_files).arch_files_size);
        StatusFilePath(status_file.as_mut_ptr(), arch_file, c".ready".as_ptr());

        if stat(status_file.as_ptr(), st.as_mut_ptr()) == 0 {
            strcpy(xlog, arch_file);
            return true;
        } else if *errno() != ENOENT {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not stat file \"%s\": %m", status_file.as_ptr())
            );
        }
    }

    /* arch_heap is probably empty, but let's make sure */
    binaryheap_reset((*arch_files).arch_heap);

    /*
     * Open the archive status directory and read through the list of files
     * with the .ready suffix, looking for the earliest files.
     */
    snprintf!(
        XLogArchiveStatusDir.as_mut_ptr(),
        MAXPGPATH as usize,
        "pg_wal/archive_status"
    );
    rldir = AllocateDir(XLogArchiveStatusDir.as_ptr());

    loop {
        rlde = ReadDir(rldir, XLogArchiveStatusDir.as_ptr());
        if rlde.is_null() {
            break;
        }

        let d_name: *mut c_char = (&raw mut (*rlde).d_name).cast::<c_char>();
        /* strlen() of a d_name (at most 1023 bytes): no overflow in int */
        let basenamelen: c_int = (strlen(d_name) as c_int).wrapping_sub(6);
        let mut basename: [c_char; MAX_XFN_CHARS as usize + 1] = [0; MAX_XFN_CHARS as usize + 1];
        let arch_file: *mut c_char;

        /* Ignore entries with unexpected number of characters */
        if basenamelen < MIN_XFN_CHARS || basenamelen > MAX_XFN_CHARS {
            continue;
        }

        /* Ignore entries with unexpected characters */
        /* size_t < int: the int (positive here) is converted to size_t */
        if strspn(d_name, VALID_XFN_CHARS.as_ptr()) < basenamelen as usize {
            continue;
        }

        /* Ignore anything not suffixed with .ready */
        if strcmp(d_name.offset(basenamelen as isize), c".ready".as_ptr()) != 0 {
            continue;
        }

        /* Truncate off the .ready */
        memcpy(
            basename.as_mut_ptr().cast::<c_void>(),
            d_name.cast::<c_void>(),
            basenamelen as usize,
        );
        *basename.as_mut_ptr().offset(basenamelen as isize) = b'\0' as c_char;

        /*
         * Store the file in our max-heap if it has a high enough priority.
         */
        if binaryheap_size((*arch_files).arch_heap) < NUM_FILES_PER_DIRECTORY_SCAN {
            /* If the heap isn't full yet, quickly add it. */
            arch_file = arch_filenames_at(binaryheap_size((*arch_files).arch_heap));
            strcpy(arch_file, basename.as_ptr());
            binaryheap_add_unordered((*arch_files).arch_heap, CStringGetDatum(arch_file));

            /* If we just filled the heap, make it a valid one. */
            if binaryheap_size((*arch_files).arch_heap) == NUM_FILES_PER_DIRECTORY_SCAN {
                binaryheap_build((*arch_files).arch_heap);
            }
        } else if ready_file_comparator(
            binaryheap_first((*arch_files).arch_heap),
            CStringGetDatum(basename.as_ptr()),
            null_mut(),
        ) > 0
        {
            /*
             * Remove the lowest priority file and add the current one to the
             * heap.
             */
            arch_file = DatumGetCString(binaryheap_remove_first((*arch_files).arch_heap));
            strcpy(arch_file, basename.as_ptr());
            binaryheap_add((*arch_files).arch_heap, CStringGetDatum(arch_file));
        }
    }
    FreeDir(rldir);

    /* If no files were found, simply return. */
    if binaryheap_empty((*arch_files).arch_heap) {
        return false;
    }

    /*
     * If we didn't fill the heap, we didn't make it a valid one.  Do that
     * now.
     */
    if binaryheap_size((*arch_files).arch_heap) < NUM_FILES_PER_DIRECTORY_SCAN {
        binaryheap_build((*arch_files).arch_heap);
    }

    /*
     * Fill arch_files array with the files to archive in ascending order of
     * priority.
     */
    (*arch_files).arch_files_size = binaryheap_size((*arch_files).arch_heap);
    let mut i: c_int = 0;
    while i < (*arch_files).arch_files_size {
        *arch_files_at(i) = DatumGetCString(binaryheap_remove_first((*arch_files).arch_heap));
        i += 1;
    }

    /* Return the highest priority file. */
    /* the heap was not empty: above zero, no overflow */
    (*arch_files).arch_files_size -= 1;
    strcpy(xlog, *arch_files_at((*arch_files).arch_files_size));

    true
}

/*
 * ready_file_comparator
 *
 * Compares the archival priority of the given files to archive.  If "a"
 * has a higher priority than "b", a negative value will be returned.  If
 * "b" has a higher priority than "a", a positive value will be returned.
 * If "a" and "b" have equivalent values, 0 will be returned.
 */
unsafe extern "C" fn ready_file_comparator(a: Datum, b: Datum, _arg: *mut c_void) -> c_int {
    let a_str: *mut c_char = DatumGetCString(a);
    let b_str: *mut c_char = DatumGetCString(b);
    let a_history: bool = IsTLHistoryFileName(a_str);
    let b_history: bool = IsTLHistoryFileName(b_str);

    /* Timeline history files always have the highest priority. */
    if a_history != b_history {
        return if a_history { -1 } else { 1 };
    }

    /* Priority is given to older files. */
    strcmp(a_str, b_str)
}

/*
 * PgArchForceDirScan
 *
 * When called, the next call to pgarch_readyXlog() will perform a
 * directory scan.  This is useful for ensuring that important files such
 * as timeline history files are archived as quickly as possible.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PgArchForceDirScan() {
    pg_atomic_write_membarrier_u32(&raw mut (*PgArch).force_dir_scan, 1);
}

/*
 * pgarch_archiveDone
 *
 * Emit notification that an xlog file has been successfully archived.
 * We do this by renaming the status file from NNN.ready to NNN.done.
 * Eventually, a checkpoint process will notice this and delete both the
 * NNN.done file and the xlog file itself.
 */
unsafe fn pgarch_archiveDone(xlog: *mut c_char) {
    pg_func!(pgarch_archiveDone);
    let mut rlogready: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut rlogdone: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

    StatusFilePath(rlogready.as_mut_ptr(), xlog, c".ready".as_ptr());
    StatusFilePath(rlogdone.as_mut_ptr(), xlog, c".done".as_ptr());

    /*
     * To avoid extra overhead, we don't durably rename the .ready file to
     * .done.  Archive commands and libraries must gracefully handle attempts
     * to re-archive files (e.g., if the server crashes just before this
     * function is called), so it should be okay if the .ready file reappears
     * after a crash.
     */
    if rename(rlogready.as_ptr(), rlogdone.as_ptr()) < 0 {
        ereport!(
            WARNING,
            errcode_for_file_access(),
            errmsg!(
                "could not rename file \"%s\" to \"%s\": %m",
                rlogready.as_ptr(),
                rlogdone.as_ptr()
            )
        );
    }
}

/*
 * pgarch_die
 *
 * Exit-time cleanup handler
 */
unsafe extern "C" fn pgarch_die(_code: c_int, _arg: Datum) {
    (*PgArch).pgprocno = INVALID_PROC_NUMBER;
}

/*
 * Interrupt handler for WAL archiver process.
 *
 * This is called in the loops pgarch_MainLoop and pgarch_ArchiverCopyLoop.
 * It checks for barrier events, config update and request for logging of
 * memory contexts, but not shutdown request because how to handle
 * shutdown request is different between those loops.
 */
unsafe fn ProcessPgArchInterrupts() {
    pg_func!(ProcessPgArchInterrupts);

    if read_volatile(&raw const ProcSignalBarrierPending) != 0 {
        ProcessProcSignalBarrier();
    }

    /* Perform logging of memory contexts of this process */
    if read_volatile(&raw const LogMemoryContextPending) != 0 {
        ProcessLogMemoryContextInterrupt();
    }

    if read_volatile(&raw const ConfigReloadPending) != 0 {
        let archiveLib: *mut c_char = pstrdup(XLogArchiveLibrary);
        let archiveLibChanged: bool;

        write_volatile(&raw mut ConfigReloadPending, false as sig_atomic_t);
        ProcessConfigFile(PGC_SIGHUP);

        if *XLogArchiveLibrary != b'\0' as c_char && *XLogArchiveCommand != b'\0' as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("both \"archive_command\" and \"archive_library\" set"),
                errdetail!("Only one of \"archive_command\", \"archive_library\" may be set.")
            );
        }

        archiveLibChanged = strcmp(XLogArchiveLibrary, archiveLib) != 0;
        pfree(archiveLib.cast::<c_void>());

        if archiveLibChanged {
            /*
             * Ideally, we would simply unload the previous archive module and
             * load the new one, but there is presently no mechanism for
             * unloading a library (see the comment above
             * internal_load_library()).  To deal with this, we simply restart
             * the archiver.  The new archive module will be loaded when the
             * new archiver process starts up.  Note that this triggers the
             * module's shutdown callback, if defined.
             */
            ereport!(
                LOG,
                errmsg!(
                    "restarting archiver process because value of \"archive_library\" was changed"
                )
            );

            proc_exit(0);
        }
    }
}

/*
 * LoadArchiveLibrary
 *
 * Loads the archiving callbacks into our local ArchiveCallbacks.
 */
unsafe fn LoadArchiveLibrary() {
    pg_func!(LoadArchiveLibrary);
    let archive_init: ArchiveModuleInit;

    if *XLogArchiveLibrary != b'\0' as c_char && *XLogArchiveCommand != b'\0' as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("both \"archive_command\" and \"archive_library\" set"),
            errdetail!("Only one of \"archive_command\", \"archive_library\" may be set.")
        );
    }

    /*
     * If shell archiving is enabled, use our special initialization function.
     * Otherwise, load the library and call its _PG_archive_module_init().
     */
    if *XLogArchiveLibrary == b'\0' as c_char {
        archive_init = Some(shell_archive_init);
    } else {
        /* (ArchiveModuleInit) load_external_function(...): void * to a
         * function pointer */
        archive_init = transmute::<*mut c_void, ArchiveModuleInit>(load_external_function(
            XLogArchiveLibrary,
            c"_PG_archive_module_init".as_ptr(),
            false,
            null_mut(),
        ));
    }

    if archive_init.is_none() {
        ereport!(
            ERROR,
            errmsg!(
                "archive modules have to define the symbol %s",
                c"_PG_archive_module_init".as_ptr()
            )
        );
    }

    ArchiveCallbacks = archive_init.unwrap_unchecked()();

    if (*ArchiveCallbacks).archive_file_cb.is_none() {
        ereport!(
            ERROR,
            errmsg!("archive modules must register an archive callback")
        );
    }

    archive_module_state = palloc0_object::<ArchiveModuleState>();
    if (*ArchiveCallbacks).startup_cb.is_some() {
        (*ArchiveCallbacks).startup_cb.unwrap_unchecked()(archive_module_state);
    }

    before_shmem_exit(Some(pgarch_call_module_shutdown_cb), 0 as Datum);
}

/*
 * Call the shutdown callback of the loaded archive module, if defined.
 */
unsafe extern "C" fn pgarch_call_module_shutdown_cb(_code: c_int, _arg: Datum) {
    if (*ArchiveCallbacks).shutdown_cb.is_some() {
        (*ArchiveCallbacks).shutdown_cb.unwrap_unchecked()(archive_module_state);
    }
}
