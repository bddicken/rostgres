/*
 * fork_process.rs
 *	 A simple wrapper on top of fork(). This does not handle the
 *	 EXEC_BACKEND case; it might be extended to do so, but it would be
 *	 considerably more complex.
 *
 * Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/postmaster/fork_process.rs
 *
 * Ported from fork_process.c.
 */

/*
 * LINUX_PROFILE is a developer symbol that nothing defines (a -D switch
 * given by hand); its code is under #[cfg(LINUX_PROFILE)].
 */

#[cfg(not(windows))]
use core::ffi::*;
#[cfg(not(windows))]
use core::mem::MaybeUninit;
#[cfg(not(windows))]
use core::ptr::null_mut;

#[cfg(not(windows))]
use pg_sys::libc::{fflush, getpid, strlen};
#[cfg(not(windows))]
use pg_sys::*;

#[cfg(not(windows))]
pg_check_decl!(fork_process());

/* #ifndef WIN32 */
/*
 * Wrapper for fork(). Return values are the same as those for fork():
 * -1 if the fork failed, 0 in the child process, and the PID of the
 * child in the parent process.  Signals are blocked while forking, so
 * the child must unblock.
 */
#[cfg(not(windows))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fork_process() -> pid_t {
    let result: pid_t;
    let oomfilename: *const c_char;
    let mut save_mask = MaybeUninit::<sigset_t>::uninit();

    #[cfg(LINUX_PROFILE)]
    let mut prof_itimer = MaybeUninit::<itimerval>::uninit();

    /*
     * Flush stdio channels just before fork, to avoid double-output problems.
     */
    fflush(null_mut());

    #[cfg(LINUX_PROFILE)]
    {
        /*
         * Linux's fork() resets the profiling timer in the child process. If we
         * want to profile child processes then we need to save and restore the
         * timer setting.  This is a waste of time if not profiling, however, so
         * only do it if commanded by specific -DLINUX_PROFILE switch.
         */
        getitimer(ITIMER_PROF as c_int, prof_itimer.as_mut_ptr());
    }

    /*
     * We start postmaster children with signals blocked.  This allows them to
     * install their own handlers before unblocking, to avoid races where they
     * might run the postmaster's handler and miss an important control
     * signal. With more analysis this could potentially be relaxed.
     */
    sigprocmask(SIG_SETMASK, &raw const BlockSig, save_mask.as_mut_ptr());
    result = fork();
    if result == 0 {
        /* fork succeeded, in child */
        MyProcPid = getpid();
        #[cfg(LINUX_PROFILE)]
        {
            setitimer(ITIMER_PROF as c_int, prof_itimer.as_ptr(), null_mut());
        }

        /*
         * By default, Linux tends to kill the postmaster in out-of-memory
         * situations, because it blames the postmaster for the sum of child
         * process sizes *including shared memory*.  (This is unbelievably
         * stupid, but the kernel hackers seem uninterested in improving it.)
         * Therefore it's often a good idea to protect the postmaster by
         * setting its OOM score adjustment negative (which has to be done in
         * a root-owned startup script).  Since the adjustment is inherited by
         * child processes, this would ordinarily mean that all the
         * postmaster's children are equally protected against OOM kill, which
         * is not such a good idea.  So we provide this code to allow the
         * children to change their OOM score adjustments again.  Both the
         * file name to write to and the value to write are controlled by
         * environment variables, which can be set by the same startup script
         * that did the original adjustment.
         */
        oomfilename = getenv(c"PG_OOM_ADJUST_FILE".as_ptr());

        if !oomfilename.is_null() {
            /*
             * Use open() not stdio, to ensure we control the open flags. Some
             * Linux security environments reject anything but O_WRONLY.
             */
            let fd: c_int = open(oomfilename, O_WRONLY, 0 as c_int);

            /* We ignore all errors */
            if fd >= 0 {
                let mut oomvalue: *const c_char = getenv(c"PG_OOM_ADJUST_VALUE".as_ptr());
                let rc: c_int;

                if oomvalue.is_null() {
                    /* supply a useful default */
                    oomvalue = c"0".as_ptr();
                }

                /* write() returns ssize_t, converted to the int rc */
                rc = write(fd, oomvalue.cast::<c_void>(), strlen(oomvalue)) as c_int;
                let _ = rc;
                close(fd);
            }
        }

        /* do post-fork initialization for random number generation */
        pg_strong_random_init();
    } else {
        /* in parent, restore signal mask */
        sigprocmask(SIG_SETMASK, save_mask.as_ptr(), null_mut());
    }

    result
}

/* #endif ! WIN32 */
