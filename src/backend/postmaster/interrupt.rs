/*-------------------------------------------------------------------------
 *
 * interrupt.rs
 *	  Interrupt handling routines.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/postmaster/interrupt.rs
 *
 * Ported from interrupt.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * ConfigReloadPending and ShutdownRequestPending are volatile sig_atomic_t
 * in the C, because the signal handlers below set them: every access, here
 * and in the other ports, is a read_volatile or a write_volatile.
 */

use core::ffi::*;
use core::ptr::{read_volatile, write_volatile};

use pg_sys::*;

pg_check_decl!(ProcessMainLoopInterrupts());
pg_check_decl!(SignalHandlerForConfigReload(_, _));
pg_check_decl!(SignalHandlerForCrashExit(_, _));
pg_check_decl!(SignalHandlerForShutdownRequest(_, _));

#[unsafe(no_mangle)]
pub static mut ConfigReloadPending: sig_atomic_t = false as sig_atomic_t;
#[unsafe(no_mangle)]
pub static mut ShutdownRequestPending: sig_atomic_t = false as sig_atomic_t;

/* ConfigReloadPending and ShutdownRequestPending have the type
 * postmaster/interrupt.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut sig_atomic_t; 2] = [
            &raw mut pg_sys::ConfigReloadPending,
            &raw mut ConfigReloadPending,
        ];
        let _: [*mut sig_atomic_t; 2] = [
            &raw mut pg_sys::ShutdownRequestPending,
            &raw mut ShutdownRequestPending,
        ];
    }
};

/*
 * Simple interrupt handler for main loops of background processes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcessMainLoopInterrupts() {
    if read_volatile(&raw const ProcSignalBarrierPending) != 0 {
        ProcessProcSignalBarrier();
    }

    if read_volatile(&raw const ConfigReloadPending) != 0 {
        write_volatile(&raw mut ConfigReloadPending, false as sig_atomic_t);
        ProcessConfigFile(PGC_SIGHUP);
    }

    if read_volatile(&raw const ShutdownRequestPending) != 0 {
        proc_exit(0);
    }

    /* Perform logging of memory contexts of this process */
    if read_volatile(&raw const LogMemoryContextPending) != 0 {
        ProcessLogMemoryContextInterrupt();
    }
}

/*
 * Simple signal handler for triggering a configuration reload.
 *
 * Normally, this handler would be used for SIGHUP. The idea is that code
 * which uses it would arrange to check the ConfigReloadPending flag at
 * convenient places inside main loops, or else call ProcessMainLoopInterrupts.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SignalHandlerForConfigReload(
    _postgres_signal_arg: c_int,
    _pg_siginfo: *const pg_signal_info,
) {
    write_volatile(&raw mut ConfigReloadPending, true as sig_atomic_t);
    SetLatch(MyLatch);
}

/*
 * Simple signal handler for exiting quickly as if due to a crash.
 *
 * Normally, this would be used for handling SIGQUIT.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SignalHandlerForCrashExit(
    _postgres_signal_arg: c_int,
    _pg_siginfo: *const pg_signal_info,
) {
    /*
     * We DO NOT want to run proc_exit() or atexit() callbacks -- we're here
     * because shared memory may be corrupted, so we don't want to try to
     * clean up our transaction.  Just nail the windows shut and get out of
     * town.  The callbacks wouldn't be safe to run from a signal handler,
     * anyway.
     *
     * Note we do _exit(2) not _exit(0).  This is to force the postmaster into
     * a system reset cycle if someone sends a manual SIGQUIT to a random
     * backend.  This is necessary precisely because we don't clean up our
     * shared memory state.  (The "dead man switch" mechanism in pmsignal.c
     * should ensure the postmaster sees this as a crash, too, but no harm in
     * being doubly sure.)
     */
    _exit(2);
}

/*
 * Simple signal handler for triggering a long-running background process to
 * shut down and exit.
 *
 * Typically, this handler would be used for SIGTERM, but some processes use
 * other signals. In particular, the checkpointer and parallel apply worker
 * exit on SIGUSR2, and the WAL writer exits on either SIGINT or SIGTERM.
 *
 * ShutdownRequestPending should be checked at a convenient place within the
 * main loop, or else the main loop should call ProcessMainLoopInterrupts.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SignalHandlerForShutdownRequest(
    _postgres_signal_arg: c_int,
    _pg_siginfo: *const pg_signal_info,
) {
    write_volatile(&raw mut ShutdownRequestPending, true as sig_atomic_t);
    SetLatch(MyLatch);
}
