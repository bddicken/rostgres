/*-------------------------------------------------------------------------
 *
 * pqsignal.rs
 *	  Backend signal(2) support (see also src/port/pqsignal.c)
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/libpq/pqsignal.rs
 *
 * Ported from pqsignal.c.
 *
 * ------------------------------------------------------------------------
 */

#[allow(unused_imports)]
use pg_sys::libc::{sigdelset, sigemptyset, sigfillset};
use pg_sys::*;

pg_check_decl!(pqinitmask());

/* Global variables */
/*
 * Tentative definitions in the C (common symbols), so zero-initialized.
 * sigset_t is a 32-bit unsigned int on macOS and a struct in glibc.
 */
#[unsafe(no_mangle)]
pub static mut UnBlockSig: sigset_t = unsafe { core::mem::zeroed() };
#[unsafe(no_mangle)]
pub static mut BlockSig: sigset_t = unsafe { core::mem::zeroed() };
#[unsafe(no_mangle)]
pub static mut StartupBlockSig: sigset_t = unsafe { core::mem::zeroed() };

/*
 * Initialize BlockSig, UnBlockSig, and StartupBlockSig.
 *
 * BlockSig is the set of signals to block when we are trying to block
 * signals.  This includes all signals we normally expect to get, but NOT
 * signals that should never be turned off.
 *
 * StartupBlockSig is the set of signals to block during startup packet
 * collection; it's essentially BlockSig minus SIGTERM, SIGQUIT, SIGALRM.
 *
 * UnBlockSig is the set of signals to block when we don't want to block
 * signals.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pqinitmask() {
    sigemptyset(&raw mut UnBlockSig);

    /* Note: InitializeWaitEventSupport() modifies UnBlockSig. */

    /* First set all signals, then clear some. */
    sigfillset(&raw mut BlockSig);
    sigfillset(&raw mut StartupBlockSig);

    /*
     * Unmark those signals that should never be blocked. Some of these signal
     * names don't exist on all platforms.  Most do, but might as well ifdef
     * them all for consistency...
     */
    #[cfg(SIGTRAP)]
    {
        sigdelset(&raw mut BlockSig, SIGTRAP);
        sigdelset(&raw mut StartupBlockSig, SIGTRAP);
    }
    #[cfg(SIGABRT)]
    {
        sigdelset(&raw mut BlockSig, SIGABRT);
        sigdelset(&raw mut StartupBlockSig, SIGABRT);
    }
    #[cfg(SIGILL)]
    {
        sigdelset(&raw mut BlockSig, SIGILL);
        sigdelset(&raw mut StartupBlockSig, SIGILL);
    }
    #[cfg(SIGFPE)]
    {
        sigdelset(&raw mut BlockSig, SIGFPE);
        sigdelset(&raw mut StartupBlockSig, SIGFPE);
    }
    #[cfg(SIGSEGV)]
    {
        sigdelset(&raw mut BlockSig, SIGSEGV);
        sigdelset(&raw mut StartupBlockSig, SIGSEGV);
    }
    #[cfg(SIGBUS)]
    {
        sigdelset(&raw mut BlockSig, SIGBUS);
        sigdelset(&raw mut StartupBlockSig, SIGBUS);
    }
    #[cfg(SIGSYS)]
    {
        sigdelset(&raw mut BlockSig, SIGSYS);
        sigdelset(&raw mut StartupBlockSig, SIGSYS);
    }
    #[cfg(SIGCONT)]
    {
        sigdelset(&raw mut BlockSig, SIGCONT);
        sigdelset(&raw mut StartupBlockSig, SIGCONT);
    }

    /* Signals unique to startup */
    #[cfg(SIGQUIT)]
    {
        sigdelset(&raw mut StartupBlockSig, SIGQUIT);
    }
    #[cfg(SIGTERM)]
    {
        sigdelset(&raw mut StartupBlockSig, SIGTERM);
    }
    #[cfg(SIGALRM)]
    {
        sigdelset(&raw mut StartupBlockSig, SIGALRM);
    }
}
