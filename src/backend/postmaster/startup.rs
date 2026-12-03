/*-------------------------------------------------------------------------
 *
 * startup.rs
 *
 * The Startup process initialises the server and performs any recovery
 * actions that have been specified. Notice that there is no "main loop"
 * since the Startup process ends as soon as initialisation is complete.
 * (in standby mode, one can think of the replay loop as a main loop,
 * though.)
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/postmaster/startup.rs
 *
 * Ported from startup.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * got_SIGHUP, shutdown_requested, promote_signaled, in_restore_command and
 * startup_progress_timer_expired are volatile sig_atomic_t in the C, because
 * signal handlers (and the timeout handler) set them: every access is a
 * read_volatile or a write_volatile, once where the C reads or writes it.
 */

use core::ffi::*;
use core::ptr::{read_volatile, write_volatile};

use pg_sys::libc::strcmp;
use pg_sys::*;

pg_check_decl!(ProcessStartupProcInterrupts());
pg_check_decl!(StartupProcessMain(_, _));
pg_check_decl!(PreRestoreCommand());
pg_check_decl!(PostRestoreCommand());
pg_check_decl!(IsPromoteSignaled());
pg_check_decl!(ResetPromoteSignaled());
pg_check_decl!(startup_progress_timeout_handler());
pg_check_decl!(disable_startup_progress_timeout());
pg_check_decl!(enable_startup_progress_timeout());
pg_check_decl!(begin_startup_progress_phase());
pg_check_decl!(has_startup_progress_timeout_expired(_, _));

/* #ifndef USE_POSTMASTER_DEATH_SIGNAL */
/*
 * On systems that need to make a system call to find out if the postmaster has
 * gone away, we'll do so only every Nth call to ProcessStartupProcInterrupts().
 * This only affects how long it takes us to detect the condition while we're
 * busy replaying WAL.  Latch waits and similar which should react immediately
 * through the usual techniques.
 */
#[cfg(not(USE_POSTMASTER_DEATH_SIGNAL))]
const POSTMASTER_POLL_RATE_LIMIT: c_int = 1024;
/* #endif */

/*
 * Flags set by interrupt handlers for later service in the redo loop.
 */
static mut got_SIGHUP: sig_atomic_t = false as sig_atomic_t;
static mut shutdown_requested: sig_atomic_t = false as sig_atomic_t;
static mut promote_signaled: sig_atomic_t = false as sig_atomic_t;

/*
 * Flag set when executing a restore command, to tell SIGTERM signal handler
 * that it's safe to just proc_exit.
 */
static mut in_restore_command: sig_atomic_t = false as sig_atomic_t;

/*
 * Time at which the most recent startup operation started.
 */
static mut startup_progress_phase_start_time: TimestampTz = 0;

/*
 * Indicates whether the startup progress interval mentioned by the user is
 * elapsed or not. TRUE if timeout occurred, FALSE otherwise.
 */
static mut startup_progress_timer_expired: sig_atomic_t = false as sig_atomic_t;

/*
 * Time between progress updates for long-running startup operations.
 */
#[unsafe(no_mangle)]
pub static mut log_startup_progress_interval: c_int = 10000; /* 10 sec */

/* log_startup_progress_interval has the type postmaster/startup.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::log_startup_progress_interval,
            &raw mut log_startup_progress_interval,
        ];
    }
};

/* Signal handlers */
/*
 * static void StartupProcTriggerHandler(SIGNAL_ARGS);
 * static void StartupProcSigHupHandler(SIGNAL_ARGS);
 */

/* Callbacks */
/*
 * static void StartupProcExit(int code, Datum arg);
 */

/* --------------------------------
 *		signal handler routines
 * --------------------------------
 */

/* SIGUSR2: set flag to finish recovery */
unsafe extern "C" fn StartupProcTriggerHandler(
    _postgres_signal_arg: c_int,
    _pg_siginfo: *const pg_signal_info,
) {
    write_volatile(&raw mut promote_signaled, true as sig_atomic_t);
    WakeupRecovery();
}

/* SIGHUP: set flag to re-read config file at next convenient time */
unsafe extern "C" fn StartupProcSigHupHandler(
    _postgres_signal_arg: c_int,
    _pg_siginfo: *const pg_signal_info,
) {
    write_volatile(&raw mut got_SIGHUP, true as sig_atomic_t);
    WakeupRecovery();
}

/* SIGTERM: set flag to abort redo and exit */
unsafe extern "C" fn StartupProcShutdownHandler(
    _postgres_signal_arg: c_int,
    _pg_siginfo: *const pg_signal_info,
) {
    if read_volatile(&raw const in_restore_command) != 0 {
        proc_exit(1);
    } else {
        write_volatile(&raw mut shutdown_requested, true as sig_atomic_t);
    }
    WakeupRecovery();
}

/*
 * Re-read the config file.
 *
 * If one of the critical walreceiver options has changed, request the startup
 * process to restart the walreceiver.
 */
unsafe fn StartupRereadConfig() {
    let conninfo: *mut c_char = pstrdup(PrimaryConnInfo);
    let slotname: *mut c_char = pstrdup(PrimarySlotName);
    let tempSlot: bool = wal_receiver_create_temp_slot;
    let conninfoChanged: bool;
    let slotnameChanged: bool;
    let mut tempSlotChanged: bool = false;

    ProcessConfigFile(PGC_SIGHUP);

    conninfoChanged = strcmp(conninfo, PrimaryConnInfo) != 0;
    slotnameChanged = strcmp(slotname, PrimarySlotName) != 0;

    /*
     * wal_receiver_create_temp_slot is used only when we have no slot
     * configured.  We do not need to track this change if it has no effect.
     */
    if !slotnameChanged && strcmp(PrimarySlotName, c"".as_ptr()) == 0 {
        tempSlotChanged = tempSlot != wal_receiver_create_temp_slot;
    }
    pfree(conninfo.cast::<c_void>());
    pfree(slotname.cast::<c_void>());

    if conninfoChanged || slotnameChanged || tempSlotChanged {
        StartupRequestWalReceiverRestart();
    }
}

/* #ifdef POSTMASTER_POLL_RATE_LIMIT: ProcessStartupProcInterrupts()'s
 * static uint32 postmaster_poll_count = 0; */
#[cfg(not(USE_POSTMASTER_DEATH_SIGNAL))]
static mut postmaster_poll_count: uint32 = 0;

/* Process various signals that might be sent to the startup process */
#[unsafe(no_mangle)]
#[allow(clippy::manual_is_multiple_of)] /* the C's `% ... == 0` */
pub unsafe extern "C" fn ProcessStartupProcInterrupts() {
    /*
     * Process any requests or signals received recently.
     */
    if read_volatile(&raw const got_SIGHUP) != 0 {
        write_volatile(&raw mut got_SIGHUP, false as sig_atomic_t);
        StartupRereadConfig();
    }

    /*
     * Check if we were requested to exit without finishing recovery.
     */
    if read_volatile(&raw const shutdown_requested) != 0 {
        proc_exit(1);
    }

    /*
     * Emergency bailout if postmaster has died.  This is to avoid the
     * necessity for manual cleanup of all postmaster children.  Do this less
     * frequently on systems for which we don't have signals to make that
     * cheap.
     */
    /* #ifdef POSTMASTER_POLL_RATE_LIMIT: the condition as the C has it */
    #[cfg(not(USE_POSTMASTER_DEATH_SIGNAL))]
    if IsUnderPostmaster
        && {
            /* postmaster_poll_count++ % POSTMASTER_POLL_RATE_LIMIT == 0: the
             * uint32 wraps, and the int limit is converted to uint32 */
            let count = postmaster_poll_count;
            postmaster_poll_count = count.wrapping_add(1);
            count % POSTMASTER_POLL_RATE_LIMIT as uint32 == 0
        }
        && !PostmasterIsAlive()
    {
        exit(1);
    }
    /* #else: the condition without the rate limit */
    #[cfg(USE_POSTMASTER_DEATH_SIGNAL)]
    if IsUnderPostmaster && !PostmasterIsAlive() {
        exit(1);
    }
    /* #endif */

    /* Process barrier events */
    if read_volatile(&raw const ProcSignalBarrierPending) != 0 {
        ProcessProcSignalBarrier();
    }

    /* Perform logging of memory contexts of this process */
    if read_volatile(&raw const LogMemoryContextPending) != 0 {
        ProcessLogMemoryContextInterrupt();
    }
}

/* --------------------------------
 *		signal handler routines
 * --------------------------------
 */
unsafe extern "C" fn StartupProcExit(_code: c_int, _arg: Datum) {
    /* Shutdown the recovery environment */
    if standbyState != STANDBY_DISABLED {
        ShutdownRecoveryTransactionEnvironment();
    }
}

/* ----------------------------------
 *	Startup Process main entry point
 * ----------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StartupProcessMain(_startup_data: *const c_void, startup_data_len: usize) {
    Assert!(startup_data_len == 0);

    AuxiliaryProcessMainCommon();

    /* Arrange to clean up at startup process exit */
    on_shmem_exit(Some(StartupProcExit), 0 as Datum);

    /*
     * Properly accept or ignore signals the postmaster might send us.
     */
    pqsignal(SIGHUP, Some(StartupProcSigHupHandler)); /* reload config file */
    pqsignal(SIGINT, PG_SIG_IGN()); /* ignore query cancel */
    pqsignal(SIGTERM, Some(StartupProcShutdownHandler)); /* request shutdown */
    /* SIGQUIT handler was already set up by InitPostmasterChild */
    InitializeTimeouts(); /* establishes SIGALRM handler */
    pqsignal(SIGPIPE, PG_SIG_IGN());
    pqsignal(SIGUSR1, Some(procsignal_sigusr1_handler));
    pqsignal(SIGUSR2, Some(StartupProcTriggerHandler));

    /*
     * Reset some signals that are accepted by postmaster but not here
     */
    pqsignal(SIGCHLD, PG_SIG_DFL());

    /*
     * Register timeouts needed for standby mode
     */
    RegisterTimeout(STANDBY_DEADLOCK_TIMEOUT, Some(StandbyDeadLockHandler));
    RegisterTimeout(STANDBY_TIMEOUT, Some(StandbyTimeoutHandler));
    RegisterTimeout(STANDBY_LOCK_TIMEOUT, Some(StandbyLockTimeoutHandler));

    /*
     * Unblock signals (they were blocked when the postmaster forked us)
     */
    sigprocmask(SIG_SETMASK, &raw const UnBlockSig, core::ptr::null_mut());

    /*
     * Do what we came for.
     */
    StartupXLOG();

    /*
     * Exit normally. Exit code 0 tells postmaster that we completed recovery
     * successfully.
     */
    proc_exit(0);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn PreRestoreCommand() {
    /*
     * Set in_restore_command to tell the signal handler that we should exit
     * right away on SIGTERM. We know that we're at a safe point to do that.
     * Check if we had already received the signal, so that we don't miss a
     * shutdown request received just before this.
     */
    write_volatile(&raw mut in_restore_command, true as sig_atomic_t);
    if read_volatile(&raw const shutdown_requested) != 0 {
        proc_exit(1);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn PostRestoreCommand() {
    write_volatile(&raw mut in_restore_command, false as sig_atomic_t);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn IsPromoteSignaled() -> bool {
    /* the sig_atomic_t (an int) converted to the bool result */
    read_volatile(&raw const promote_signaled) != 0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResetPromoteSignaled() {
    write_volatile(&raw mut promote_signaled, false as sig_atomic_t);
}

/*
 * Set a flag indicating that it's time to log a progress report.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn startup_progress_timeout_handler() {
    write_volatile(
        &raw mut startup_progress_timer_expired,
        true as sig_atomic_t,
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn disable_startup_progress_timeout() {
    /* Feature is disabled. */
    if log_startup_progress_interval == 0 {
        return;
    }

    disable_timeout(STARTUP_PROGRESS_TIMEOUT, false);
    write_volatile(
        &raw mut startup_progress_timer_expired,
        false as sig_atomic_t,
    );
}

/*
 * Set the start timestamp of the current operation and enable the timeout.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn enable_startup_progress_timeout() {
    let fin_time: TimestampTz;

    /* Feature is disabled. */
    if log_startup_progress_interval == 0 {
        return;
    }

    startup_progress_phase_start_time = GetCurrentTimestamp();
    fin_time = TimestampTzPlusMilliseconds(
        startup_progress_phase_start_time,
        log_startup_progress_interval as int64,
    );
    enable_timeout_every(
        STARTUP_PROGRESS_TIMEOUT,
        fin_time,
        log_startup_progress_interval,
    );
}

/*
 * A thin wrapper to first disable and then enable the startup progress
 * timeout.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn begin_startup_progress_phase() {
    /* Feature is disabled. */
    if log_startup_progress_interval == 0 {
        return;
    }

    disable_startup_progress_timeout();
    enable_startup_progress_timeout();
}

/*
 * Report whether startup progress timeout has occurred. Reset the timer flag
 * if it did, set the elapsed time to the out parameters and return true,
 * otherwise return false.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_startup_progress_timeout_expired(
    secs: *mut c_long,
    usecs: *mut c_int,
) -> bool {
    let mut seconds: c_long = 0; /* uninitialized in the C */
    let mut useconds: c_int = 0; /* uninitialized in the C */
    let now: TimestampTz;

    /* No timeout has occurred. */
    if read_volatile(&raw const startup_progress_timer_expired) == 0 {
        return false;
    }

    /* Calculate the elapsed time. */
    now = GetCurrentTimestamp();
    TimestampDifference(
        startup_progress_phase_start_time,
        now,
        &raw mut seconds,
        &raw mut useconds,
    );

    *secs = seconds;
    *usecs = useconds;
    write_volatile(
        &raw mut startup_progress_timer_expired,
        false as sig_atomic_t,
    );

    true
}
