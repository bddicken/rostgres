/*-------------------------------------------------------------------------
 *
 * pqsignal.rs
 *	  reliable BSD-style signal(2) routine stolen from RWW who stole it
 *	  from Stevens...
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/port/pqsignal.rs
 *
 *	This is the signal() implementation from "Advanced Programming in the UNIX
 *	Environment", with minor changes.  It was originally a replacement needed
 *	for old SVR4 systems whose signal() behaved as if sa_flags = SA_RESETHAND |
 *	SA_NODEFER, also known as "unreliable" signals due to races when the
 *	handler was reset.
 *
 *	By now, all known modern Unix systems have a "reliable" signal() call.
 *	We still don't want to use it though, because it remains
 *	implementation-defined by both C99 and POSIX whether the handler is reset
 *	or signals are blocked when the handler runs, and default restart behavior
 *	is also unspecified.  Therefore we take POSIX's advice and call sigaction()
 *	so we can provide explicit sa_flags, but wrap it in this more convenient
 *	traditional interface style.  It also provides a place to set any extra
 *	flags we want everywhere, such as SA_NOCLDSTOP.
 *
 *	Windows, of course, is resolutely in a class by itself.  In the backend,
 *	this relies on pqsigaction() in src/backend/port/win32/signal.c, which
 *	provides limited emulation of reliable signals.
 *
 *	Frontend programs can use this version of pqsignal() to forward to the
 *	native Windows signal() call if they wish, but beware that Windows signals
 *	behave quite differently.  Only the 6 signals required by C are supported.
 *	SIGINT handlers run in another thread instead of interrupting an existing
 *	thread, and the others don't interrupt system calls either, so SA_RESTART
 *	is moot.  All except SIGFPE have SA_RESETHAND semantics, meaning the
 *	handler is reset to SIG_DFL each time it runs.  The set of things you are
 *	allowed to do in a handler is also much more restricted than on Unix,
 *	according to the documentation.
 *
 * Ported from pqsignal.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 * ------------------------------------------------------------------------
 */

use core::ffi::c_int;
#[cfg(HAVE_SA_SIGINFO)]
use core::ffi::c_void;
use core::mem::{MaybeUninit, transmute};
use core::ptr::{null_mut, read_volatile, write_volatile};

use pg_sys::libc::{SIG_DFL, SIG_IGN, errno, getpid, sa_handler_ptr, sigemptyset};
#[cfg(HAVE_SA_SIGINFO)]
use pg_sys::libc::{sa_sigaction_ptr, si_pid, si_uid};
use pg_sys::*;

/* #ifndef FRONTEND: <unistd.h>, libpq/pqsignal.h, miscadmin.h */

/*
 * "#define pqsignal pqsignal_be" (port.h, the server's side): the C's
 * pqsignal() is exported as pqsignal_be.
 */
pg_check_decl!(pqsignal_be(_, _));

/*
 * #ifdef PG_SIGNAL_COUNT			/ * Windows * /
 * #define PG_NSIG (PG_SIGNAL_COUNT)
 * #elif defined(NSIG)
 * #define PG_NSIG (NSIG)
 * #else
 * #define PG_NSIG (64)			/ * XXX: wild guess * /
 * #endif
 *
 * PG_SIGNAL_COUNT is win32_port.h's.  NSIG is <signal.h>'s on macOS and
 * in glibc (the bindings have it; a platform without it fails to compile
 * here, where the C would take 64).
 */
#[cfg(windows)]
const PG_NSIG: c_int = PG_SIGNAL_COUNT as c_int;
#[cfg(not(windows))]
const PG_NSIG: c_int = NSIG as c_int;

/*
 * #if !(defined(WIN32) && defined(FRONTEND))
 * #define USE_SIGACTION
 * #endif
 *
 * #if defined(USE_SIGACTION) && defined(HAVE_SA_SIGINFO)
 * #define USE_SIGINFO
 * #endif
 *
 * The server always has USE_SIGACTION, so USE_SIGINFO is HAVE_SA_SIGINFO.
 */

/* Check a couple of common signals to make sure PG_NSIG is accurate. */
const _: () = assert!(SIGUSR2 < PG_NSIG, "SIGUSR2 >= PG_NSIG");
const _: () = assert!(SIGHUP < PG_NSIG, "SIGHUP >= PG_NSIG");
const _: () = assert!(SIGTERM < PG_NSIG, "SIGTERM >= PG_NSIG");
const _: () = assert!(SIGALRM < PG_NSIG, "SIGALRM >= PG_NSIG");

/*
 * static volatile pqsigfunc pqsignal_handlers[PG_NSIG];
 *
 * Every access is volatile, through pqsignal_handler_ptr().
 */
static mut pqsignal_handlers: [pqsigfunc; PG_NSIG as usize] = [None; PG_NSIG as usize];

/*
 * &pqsignal_handlers[signo], unchecked as in the C: both callers assert
 * that signo is in range, and a handler must not panic.
 */
#[inline(always)]
unsafe fn pqsignal_handler_ptr(signo: c_int) -> *mut pqsigfunc {
    (&raw mut pqsignal_handlers as *mut pqsigfunc).offset(signo as isize)
}

/*
 * Except when called with SIG_IGN or SIG_DFL, pqsignal() sets up this function
 * as the handler for all signals.  This wrapper handler function checks that
 * it is called within a process that knew to maintain MyProcPid, and not a
 * child process forked by system(3), etc.  This check ensures that such child
 * processes do not modify shared memory, which is often detrimental.  If the
 * check succeeds, the function originally provided to pqsignal() is called.
 * Otherwise, the default signal handler is installed and then called.
 *
 * This wrapper also handles restoring the value of errno.
 */
/*
 * #if defined(USE_SIGACTION) && defined(USE_SIGINFO)
 * static void
 * wrapper_handler(int postgres_signal_arg, siginfo_t *info, void *context)
 * #else							/ * no USE_SIGINFO * /
 * static void
 * wrapper_handler(int postgres_signal_arg)
 * #endif
 *
 * The two signatures are one function whose last two parameters exist
 * under HAVE_SA_SIGINFO.
 */
unsafe extern "C" fn wrapper_handler(
    postgres_signal_arg: c_int,
    #[cfg(HAVE_SA_SIGINFO)] info: *mut siginfo_t,
    #[cfg(HAVE_SA_SIGINFO)] _context: *mut c_void,
) {
    let save_errno: c_int = *errno();
    let mut pg_info = MaybeUninit::<pg_signal_info>::uninit();

    Assert!(postgres_signal_arg > 0);
    Assert!(postgres_signal_arg < PG_NSIG);

    /* #ifndef FRONTEND */

    /*
     * We expect processes to set MyProcPid before calling pqsignal() or
     * before accepting signals.
     */
    Assert!(MyProcPid != 0);
    Assert!(MyProcPid != PostmasterPid || !IsUnderPostmaster);

    if unlikely(MyProcPid != getpid()) {
        pqsignal(postgres_signal_arg, PG_SIG_DFL());
        let _ = raise(postgres_signal_arg);
        return;
    }
    /* #endif */

    /* #ifdef HAVE_SA_SIGINFO */
    #[cfg(HAVE_SA_SIGINFO)]
    {
        /*
         * If supported by the system, forward interesting information from the
         * system's extended signal information to our platform independent
         * format.
         */
        /* pid_t and uid_t are converted to the uint32 members */
        (*pg_info.as_mut_ptr()).pid = si_pid(info) as uint32;
        (*pg_info.as_mut_ptr()).uid = si_uid(info) as uint32;
    }
    /* #else */
    #[cfg(not(HAVE_SA_SIGINFO))]
    {
        /*
         * Otherwise forward values indicating that we do not have the
         * information.
         */
        (*pg_info.as_mut_ptr()).pid = 0;
        (*pg_info.as_mut_ptr()).uid = 0;
    }
    /* #endif */

    read_volatile(pqsignal_handler_ptr(postgres_signal_arg)).unwrap_unchecked()(
        postgres_signal_arg,
        pg_info.as_ptr(),
    );

    *errno() = save_errno;
}

/*
 * Set up a signal handler, with SA_RESTART, for signal "signo"
 *
 * Note: the actual name of this function is either pqsignal_fe when
 * compiled with -DFRONTEND, or pqsignal_be when compiled without that.
 * This is to avoid a name collision with libpq's legacy-pqsignal.c.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pqsignal_be(signo: c_int, func: pqsigfunc) {
    /* #ifdef USE_SIGACTION */
    let mut act = MaybeUninit::<sigaction>::uninit();
    /* #else: void (*wrapper_func_ptr) (int); */
    /*
     * The comparisons are of the pointer values (PG_SIG_IGN is the address
     * 1, PG_SIG_DFL the null pointer), as in the C.
     */
    #[allow(unpredictable_function_pointer_comparisons)]
    let is_ign: bool = func == PG_SIG_IGN();
    #[allow(unpredictable_function_pointer_comparisons)]
    let is_dfl: bool = func == PG_SIG_DFL();

    Assert!(signo > 0);
    Assert!(signo < PG_NSIG);

    /* set up indirection handler */
    if !(is_ign || is_dfl) {
        write_volatile(pqsignal_handler_ptr(signo), func); /* assumed atomic */
    }

    /*
     * Configure system to either ignore/reset the signal handler, or to
     * forward it to wrapper_handler.
     */
    /* #ifdef USE_SIGACTION */
    sigemptyset(&raw mut (*act.as_mut_ptr()).sa_mask);
    (*act.as_mut_ptr()).sa_flags = SA_RESTART as c_int;

    /*
     * SIG_IGN and SIG_DFL are the addresses 1 and 0 as handlers (libc.rs);
     * they are stored, never called.
     */
    if is_ign {
        *sa_handler_ptr(act.as_mut_ptr()) =
            transmute::<usize, Option<unsafe extern "C" fn(c_int)>>(SIG_IGN);
    } else if is_dfl {
        *sa_handler_ptr(act.as_mut_ptr()) =
            transmute::<usize, Option<unsafe extern "C" fn(c_int)>>(SIG_DFL);
    } else {
        /* #ifdef USE_SIGINFO */
        #[cfg(HAVE_SA_SIGINFO)]
        {
            *sa_sigaction_ptr(act.as_mut_ptr()) = Some(wrapper_handler);
            (*act.as_mut_ptr()).sa_flags |= SA_SIGINFO as c_int;
        }
        /* #else */
        #[cfg(not(HAVE_SA_SIGINFO))]
        {
            *sa_handler_ptr(act.as_mut_ptr()) = Some(wrapper_handler);
        }
        /* #endif */
    }

    /* #ifdef SA_NOCLDSTOP */
    #[cfg(SA_NOCLDSTOP)]
    if signo == SIGCHLD as c_int {
        (*act.as_mut_ptr()).sa_flags |= SA_NOCLDSTOP as c_int;
    }
    /* #endif */
    if sigaction(signo, act.as_ptr(), null_mut()) < 0 {
        Assert!(false); /* probably indicates coding error */
    }
    /* #else							/ * no USE_SIGACTION * / */
    // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
    /* #endif */
}
