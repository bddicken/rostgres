/*-------------------------------------------------------------------------
 *
 * ipc.rs
 *	  POSTGRES inter-process communication definitions.
 *
 * This file is misnamed, as it no longer has much of anything directly
 * to do with IPC.  The functionality here is concerned with managing
 * exit-time cleanup for either a postmaster or a backend.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/storage/ipc/ipc.rs
 *
 * Ported from ipc.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * InterruptPending, ProcDiePending and QueryCancelPending are volatile
 * sig_atomic_t in the C, InterruptHoldoffCount and CritSectionCount volatile
 * uint32 (miscadmin.h): every store to them is a write_volatile.
 *
 * The three callback arrays are reached through onexit_at(), which computes
 * the element's address as the C's subscript does, without a bounds check;
 * every index used is between 0 and MAX_ON_EXITS - 1, by the tests in the
 * registration functions and the loops' own conditions.
 *
 * The callbacks are called as the C calls them: the index is decremented
 * first, then the entry at the new index is read and called, so that an
 * entry is off the list before its function runs.
 *
 * #ifdef PROFILE_PID_DIR is a developer symbol that nothing defines; its code
 * is under #[cfg(PROFILE_PID_DIR)].
 */

use core::ffi::*;
use core::ptr::{null, null_mut, write_volatile};

#[cfg(PROFILE_PID_DIR)]
use pg_sys::libc::getpid;
use pg_sys::*;

pg_check_decl!(proc_exit(_));
pg_check_decl!(shmem_exit(_));
pg_check_decl!(on_proc_exit(_, _));
pg_check_decl!(before_shmem_exit(_, _));
pg_check_decl!(on_shmem_exit(_, _));
pg_check_decl!(cancel_before_shmem_exit(_, _));
pg_check_decl!(on_exit_reset());
pg_check_decl!(check_on_shmem_exit_lists_are_empty());

/*
 * This flag is set during proc_exit() to change ereport()'s behavior,
 * so that an ereport() from an on_proc_exit routine cannot get us out
 * of the exit procedure.  We do NOT want to go back to the idle loop...
 */
#[unsafe(no_mangle)]
pub static mut proc_exit_inprogress: bool = false;

/*
 * Set when shmem_exit() is in progress.
 */
#[unsafe(no_mangle)]
pub static mut shmem_exit_inprogress: bool = false;

/* the variables have the types storage/ipc.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::proc_exit_inprogress,
            &raw mut proc_exit_inprogress,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::shmem_exit_inprogress,
            &raw mut shmem_exit_inprogress,
        ];
    }
};

/*
 * This flag tracks whether we've called atexit() in the current process
 * (or in the parent postmaster).
 */
static mut atexit_callback_setup: bool = false;

/* local functions */
/* static void proc_exit_prepare(int code); */

/* ----------------------------------------------------------------
 *						exit() handling stuff
 *
 * These functions are in generally the same spirit as atexit(),
 * but provide some additional features we need --- in particular,
 * we want to register callbacks to invoke when we are disconnecting
 * from a broken shared-memory context but not exiting the postmaster.
 *
 * Callback functions can take zero, one, or two args: the first passed
 * arg is the integer exitcode, the second is the Datum supplied when
 * the callback was registered.
 * ----------------------------------------------------------------
 */

const MAX_ON_EXITS: c_int = 20;

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(clippy::upper_case_acronyms)]
struct ONEXIT {
    function: pg_on_exit_callback,
    arg: Datum,
}

/* the layout of the C's struct (checked against the C with offsetof) */
const _: () = assert!(core::mem::size_of::<ONEXIT>() == 16);
const _: () = assert!(core::mem::offset_of!(ONEXIT, function) == 0);
const _: () = assert!(core::mem::offset_of!(ONEXIT, arg) == 8);

const ONEXIT_ZERO: ONEXIT = ONEXIT {
    function: None,
    arg: 0 as Datum,
};

static mut on_proc_exit_list: [ONEXIT; MAX_ON_EXITS as usize] =
    [ONEXIT_ZERO; MAX_ON_EXITS as usize];
static mut on_shmem_exit_list: [ONEXIT; MAX_ON_EXITS as usize] =
    [ONEXIT_ZERO; MAX_ON_EXITS as usize];
static mut before_shmem_exit_list: [ONEXIT; MAX_ON_EXITS as usize] =
    [ONEXIT_ZERO; MAX_ON_EXITS as usize];

static mut on_proc_exit_index: c_int = 0;
static mut on_shmem_exit_index: c_int = 0;
static mut before_shmem_exit_index: c_int = 0;

/* &list[i] */
#[inline(always)]
unsafe fn onexit_at(list: *mut [ONEXIT; MAX_ON_EXITS as usize], i: c_int) -> *mut ONEXIT {
    list.cast::<ONEXIT>().offset(i as isize)
}

/* ----------------------------------------------------------------
 *		proc_exit
 *
 *		this function calls all the callbacks registered
 *		for it (to free resources) and then calls exit.
 *
 *		This should be the only function to call exit().
 *		-cim 2/6/90
 *
 *		Unfortunately, we can't really guarantee that add-on code
 *		obeys the rule of not calling exit() directly.  So, while
 *		this is the preferred way out of the system, we also register
 *		an atexit callback that will make sure cleanup happens.
 * ----------------------------------------------------------------
 */
/*
 * pg_noreturn in storage/ipc.h; the binding returns (), and so does the port
 * (port/RULES.md, section 7).  exit() does not return.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn proc_exit(code: c_int) {
    pg_func!(proc_exit);
    /* not safe if forked by system(), etc. */
    if MyProcPid != pg_sys::libc::getpid() {
        elog!(PANIC, "proc_exit() called in child process");
    }

    /* Clean up everything that must be cleaned up */
    proc_exit_prepare(code);

    /* #ifdef PROFILE_PID_DIR */
    #[cfg(PROFILE_PID_DIR)]
    {
        /*
         * If we are profiling ourself then gprof's mcleanup() is about to
         * write out a profile to ./gmon.out.  Since mcleanup() always uses a
         * fixed file name, each backend will overwrite earlier profiles. To
         * fix that, we create a separate subdirectory for each backend
         * (./gprof/pid) and 'cd' to that subdirectory before we exit() - that
         * forces mcleanup() to write each profile into its own directory.  We
         * end up with something like: $PGDATA/gprof/8829/gmon.out
         * $PGDATA/gprof/8845/gmon.out ...
         *
         * To avoid undesirable disk space bloat, autovacuum workers are
         * discriminated against: all their gmon.out files go into the same
         * subdirectory.  Without this, an installation that is "just sitting
         * there" nonetheless eats megabytes of disk space every few seconds.
         *
         * Note that we do this here instead of in an on_proc_exit() callback
         * because we want to ensure that this code executes last - we don't
         * want to interfere with any other on_proc_exit() callback.  For the
         * same reason, we do not include it in proc_exit_prepare ... so if
         * you are exiting in the "wrong way" you won't drop your profile in a
         * nice place.
         */
        let mut gprofDirName: [c_char; 32] = [0; 32];

        if AmAutoVacuumWorkerProcess() {
            snprintf!(gprofDirName.as_mut_ptr(), 32, "gprof/avworker");
        } else {
            snprintf!(gprofDirName.as_mut_ptr(), 32, "gprof/%d", getpid());
        }

        /*
         * Use mkdir() instead of MakePGDirectory() since we aren't making a
         * PG directory here.
         */
        mkdir(c"gprof".as_ptr(), (S_IRWXU | S_IRWXG | S_IRWXO) as _);
        mkdir(gprofDirName.as_ptr(), (S_IRWXU | S_IRWXG | S_IRWXO) as _);
        chdir(gprofDirName.as_ptr());
    }
    /* #endif */

    elog!(DEBUG3, "exit(%d)", code);

    exit(code);
}

/*
 * Code shared between proc_exit and the atexit handler.  Note that in
 * normal exit through proc_exit, this will actually be called twice ...
 * but the second call will have nothing to do.
 */
unsafe fn proc_exit_prepare(code: c_int) {
    pg_func!(proc_exit_prepare);
    /*
     * Once we set this flag, we are committed to exit.  Any ereport() will
     * NOT send control back to the main loop, but right back here.
     */
    proc_exit_inprogress = true;

    /*
     * Forget any pending cancel or die requests; we're doing our best to
     * close up shop already.  Note that the signal handlers will not set
     * these flags again, now that proc_exit_inprogress is set.
     */
    write_volatile(&raw mut InterruptPending, false as sig_atomic_t);
    write_volatile(&raw mut ProcDiePending, false as sig_atomic_t);
    write_volatile(&raw mut QueryCancelPending, false as sig_atomic_t);
    write_volatile(&raw mut InterruptHoldoffCount, 1);
    write_volatile(&raw mut CritSectionCount, 0);

    /*
     * Also clear the error context stack, to prevent error callbacks from
     * being invoked by any elog/ereport calls made during proc_exit. Whatever
     * context they might want to offer is probably not relevant, and in any
     * case they are likely to fail outright after we've done things like
     * aborting any open transaction.  (In normal exit scenarios the context
     * stack should be empty anyway, but it might not be in the case of
     * elog(FATAL) for example.)
     */
    error_context_stack = null_mut();
    /* For the same reason, reset debug_query_string before it's clobbered */
    debug_query_string = null();

    /* do our shared memory exits first */
    shmem_exit(code);

    elog!(
        DEBUG3,
        "proc_exit(%d): %d callbacks to make",
        code,
        on_proc_exit_index
    );

    /*
     * call all the registered callbacks.
     *
     * Note that since we decrement on_proc_exit_index each time, if a
     * callback calls ereport(ERROR) or ereport(FATAL) then it won't be
     * invoked again when control comes back here (nor will the
     * previously-completed callbacks).  So, an infinite loop should not be
     * possible.
     */
    loop {
        /* --on_proc_exit_index: at least -1, as the loop stops at 0 */
        on_proc_exit_index -= 1;
        if on_proc_exit_index < 0 {
            break;
        }
        (*onexit_at(&raw mut on_proc_exit_list, on_proc_exit_index))
            .function
            .unwrap_unchecked()(
            code,
            (*onexit_at(&raw mut on_proc_exit_list, on_proc_exit_index)).arg,
        );
    }

    on_proc_exit_index = 0;
}

/* ------------------
 * Run all of the on_shmem_exit routines --- but don't actually exit.
 * This is used by the postmaster to re-initialize shared memory and
 * semaphores after a backend dies horribly.  As with proc_exit(), we
 * remove each callback from the list before calling it, to avoid
 * infinite loop in case of error.
 * ------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shmem_exit(code: c_int) {
    pg_func!(shmem_exit);
    shmem_exit_inprogress = true;

    /*
     * Release any LWLocks we might be holding before callbacks run. This
     * prevents accessing locks in detached DSM segments and allows callbacks
     * to acquire new locks.
     */
    LWLockReleaseAll();

    /*
     * Call before_shmem_exit callbacks.
     *
     * These should be things that need most of the system to still be up and
     * working, such as cleanup of temp relations, which requires catalog
     * access.
     */
    elog!(
        DEBUG3,
        "shmem_exit(%d): %d before_shmem_exit callbacks to make",
        code,
        before_shmem_exit_index
    );
    loop {
        /* --before_shmem_exit_index: at least -1, as the loop stops at 0 */
        before_shmem_exit_index -= 1;
        if before_shmem_exit_index < 0 {
            break;
        }
        (*onexit_at(&raw mut before_shmem_exit_list, before_shmem_exit_index))
            .function
            .unwrap_unchecked()(
            code,
            (*onexit_at(&raw mut before_shmem_exit_list, before_shmem_exit_index)).arg,
        );
    }
    before_shmem_exit_index = 0;

    /*
     * Call dynamic shared memory callbacks.
     *
     * These serve the same purpose as late callbacks, but for dynamic shared
     * memory segments rather than the main shared memory segment.
     * dsm_backend_shutdown() has the same kind of progressive logic we use
     * for the main shared memory segment; namely, it unregisters each
     * callback before invoking it, so that we don't get stuck in an infinite
     * loop if one of those callbacks itself throws an ERROR or FATAL.
     *
     * Note that explicitly calling this function here is quite different from
     * registering it as an on_shmem_exit callback for precisely this reason:
     * if one dynamic shared memory callback errors out, the remaining
     * callbacks will still be invoked.  Thus, hard-coding this call puts it
     * equal footing with callbacks for the main shared memory segment.
     */
    dsm_backend_shutdown();

    /*
     * Call on_shmem_exit callbacks.
     *
     * These are generally releasing low-level shared memory resources.  In
     * some cases, this is a backstop against the possibility that the early
     * callbacks might themselves fail, leading to re-entry to this routine;
     * in other cases, it's cleanup that only happens at process exit.
     */
    elog!(
        DEBUG3,
        "shmem_exit(%d): %d on_shmem_exit callbacks to make",
        code,
        on_shmem_exit_index
    );
    loop {
        /* --on_shmem_exit_index: at least -1, as the loop stops at 0 */
        on_shmem_exit_index -= 1;
        if on_shmem_exit_index < 0 {
            break;
        }
        (*onexit_at(&raw mut on_shmem_exit_list, on_shmem_exit_index))
            .function
            .unwrap_unchecked()(
            code,
            (*onexit_at(&raw mut on_shmem_exit_list, on_shmem_exit_index)).arg,
        );
    }
    on_shmem_exit_index = 0;

    shmem_exit_inprogress = false;
}

/* ----------------------------------------------------------------
 *		atexit_callback
 *
 *		Backstop to ensure that direct calls of exit() don't mess us up.
 *
 * Somebody who was being really uncooperative could call _exit(),
 * but for that case we have a "dead man switch" that will make the
 * postmaster treat it as a crash --- see pmsignal.c.
 * ----------------------------------------------------------------
 */
unsafe extern "C" fn atexit_callback() {
    /* Clean up everything that must be cleaned up */
    /* ... too bad we don't know the real exit code ... */
    proc_exit_prepare(-1);
}

/* ----------------------------------------------------------------
 *		on_proc_exit
 *
 *		this function adds a callback function to the list of
 *		functions invoked by proc_exit().   -cim 2/6/90
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn on_proc_exit(function: pg_on_exit_callback, arg: Datum) {
    pg_func!(on_proc_exit);
    if on_proc_exit_index >= MAX_ON_EXITS {
        ereport!(
            FATAL,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg_internal!("out of on_proc_exit slots")
        );
    }

    (*onexit_at(&raw mut on_proc_exit_list, on_proc_exit_index)).function = function;
    (*onexit_at(&raw mut on_proc_exit_list, on_proc_exit_index)).arg = arg;

    /* below MAX_ON_EXITS before the increment, by the test above */
    on_proc_exit_index += 1;

    if !atexit_callback_setup {
        atexit(Some(atexit_callback));
        atexit_callback_setup = true;
    }
}

/* ----------------------------------------------------------------
 *		before_shmem_exit
 *
 *		Register early callback to perform user-level cleanup,
 *		e.g. transaction abort, before we begin shutting down
 *		low-level subsystems.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn before_shmem_exit(function: pg_on_exit_callback, arg: Datum) {
    pg_func!(before_shmem_exit);
    if before_shmem_exit_index >= MAX_ON_EXITS {
        ereport!(
            FATAL,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg_internal!("out of before_shmem_exit slots")
        );
    }

    (*onexit_at(&raw mut before_shmem_exit_list, before_shmem_exit_index)).function = function;
    (*onexit_at(&raw mut before_shmem_exit_list, before_shmem_exit_index)).arg = arg;

    /* below MAX_ON_EXITS before the increment, by the test above */
    before_shmem_exit_index += 1;

    if !atexit_callback_setup {
        atexit(Some(atexit_callback));
        atexit_callback_setup = true;
    }
}

/* ----------------------------------------------------------------
 *		on_shmem_exit
 *
 *		Register ordinary callback to perform low-level shutdown
 *		(e.g. releasing our PGPROC); run after before_shmem_exit
 *		callbacks and before on_proc_exit callbacks.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn on_shmem_exit(function: pg_on_exit_callback, arg: Datum) {
    pg_func!(on_shmem_exit);
    if on_shmem_exit_index >= MAX_ON_EXITS {
        ereport!(
            FATAL,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg_internal!("out of on_shmem_exit slots")
        );
    }

    (*onexit_at(&raw mut on_shmem_exit_list, on_shmem_exit_index)).function = function;
    (*onexit_at(&raw mut on_shmem_exit_list, on_shmem_exit_index)).arg = arg;

    /* below MAX_ON_EXITS before the increment, by the test above */
    on_shmem_exit_index += 1;

    if !atexit_callback_setup {
        atexit(Some(atexit_callback));
        atexit_callback_setup = true;
    }
}

/* ----------------------------------------------------------------
 *		cancel_before_shmem_exit
 *
 *		this function removes a previously-registered before_shmem_exit
 *		callback.  We only look at the latest entry for removal, as we
 * 		expect callers to add and remove temporary before_shmem_exit
 * 		callbacks in strict LIFO order.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
#[allow(unpredictable_function_pointer_comparisons)]
pub unsafe extern "C" fn cancel_before_shmem_exit(function: pg_on_exit_callback, arg: Datum) {
    pg_func!(cancel_before_shmem_exit);
    /* before_shmem_exit_index - 1: at least 0 once the first test holds */
    if before_shmem_exit_index > 0
        && (*onexit_at(&raw mut before_shmem_exit_list, before_shmem_exit_index - 1)).function
            == function
        && (*onexit_at(&raw mut before_shmem_exit_list, before_shmem_exit_index - 1)).arg == arg
    {
        before_shmem_exit_index -= 1;
    } else {
        /* "%p" with the function pointer; "0x%" PRIx64 with the Datum */
        elog!(
            ERROR,
            "before_shmem_exit callback (%p,0x%llx) is not the latest entry",
            core::mem::transmute::<pg_on_exit_callback, *const c_void>(function),
            arg as uint64
        );
    }
}

/* ----------------------------------------------------------------
 *		on_exit_reset
 *
 *		this function clears all on_proc_exit() and on_shmem_exit()
 *		registered functions.  This is used just after forking a backend,
 *		so that the backend doesn't believe it should call the postmaster's
 *		on-exit routines when it exits...
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn on_exit_reset() {
    before_shmem_exit_index = 0;
    on_shmem_exit_index = 0;
    on_proc_exit_index = 0;
    reset_on_dsm_detach();
}

/* ----------------------------------------------------------------
 *		check_on_shmem_exit_lists_are_empty
 *
 *		Debugging check that no shmem cleanup handlers have been registered
 *		prematurely in the current process.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_on_shmem_exit_lists_are_empty() {
    pg_func!(check_on_shmem_exit_lists_are_empty);
    if before_shmem_exit_index != 0 {
        elog!(FATAL, "before_shmem_exit has been called prematurely");
    }
    if on_shmem_exit_index != 0 {
        elog!(FATAL, "on_shmem_exit has been called prematurely");
    }
    /* Checking DSM detach state seems unnecessary given the above */
}
