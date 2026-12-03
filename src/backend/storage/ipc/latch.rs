/*-------------------------------------------------------------------------
 *
 * latch.rs
 *	  Routines for inter-process latches
 *
 * The latch interface is a reliable replacement for the common pattern of
 * using pg_usleep() or select() to wait until a signal arrives, where the
 * signal handler sets a flag variable.  See latch.h for more information
 * on how to use them.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/storage/ipc/latch.rs
 *
 * Ported from latch.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * The Latch fields are plain sig_atomic_t, int and bool in the C, read and
 * written with plain accesses around pg_memory_barrier(); the port does the
 * same.  The code under #ifdef WIN32 is under cfg(windows).
 */

use core::ffi::*;
use core::mem::MaybeUninit;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(InitializeLatchWaitSet());
pg_check_decl!(InitLatch(_));
pg_check_decl!(InitSharedLatch(_));
pg_check_decl!(OwnLatch(_));
pg_check_decl!(DisownLatch(_));
pg_check_decl!(WaitLatch(_, _, _, _));
pg_check_decl!(WaitLatchOrSocket(_, _, _, _, _));
pg_check_decl!(SetLatch(_));
pg_check_decl!(ResetLatch(_));

/* A common WaitEventSet used to implement WaitLatch() */
static mut LatchWaitSet: *mut WaitEventSet = null_mut();

/* The positions of the latch and PM death events in LatchWaitSet */
const LatchWaitSetLatchPos: c_int = 0;
const LatchWaitSetPostmasterDeathPos: c_int = 1;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitializeLatchWaitSet() {
    let mut latch_pos: c_int; /* PG_USED_FOR_ASSERTS_ONLY */

    Assert!(LatchWaitSet.is_null());

    /* Set up the WaitEventSet used by WaitLatch(). */
    LatchWaitSet = CreateWaitEventSet(null_mut(), 2);
    latch_pos = AddWaitEventToSet(
        LatchWaitSet,
        WL_LATCH_SET as uint32,
        PGINVALID_SOCKET,
        MyLatch,
        null_mut(),
    );
    Assert!(latch_pos == LatchWaitSetLatchPos);

    /*
     * WaitLatch will modify this to WL_EXIT_ON_PM_DEATH or
     * WL_POSTMASTER_DEATH on each call.
     */
    if IsUnderPostmaster {
        latch_pos = AddWaitEventToSet(
            LatchWaitSet,
            WL_EXIT_ON_PM_DEATH as uint32,
            PGINVALID_SOCKET,
            null_mut(),
            null_mut(),
        );
        Assert!(latch_pos == LatchWaitSetPostmasterDeathPos);
    }
}

/*
 * Initialize a process-local latch.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitLatch(latch: *mut Latch) {
    #[cfg(windows)]
    pg_func!(InitLatch);
    (*latch).is_set = false as sig_atomic_t;
    (*latch).maybe_sleeping = false as sig_atomic_t;
    (*latch).owner_pid = MyProcPid;
    (*latch).is_shared = false;

    /* #ifdef WIN32 */
    #[cfg(windows)]
    {
        (*latch).event = CreateEvent(null_mut(), TRUE, FALSE, null_mut());
        if (*latch).event.is_null() {
            elog!(ERROR, "CreateEvent failed: error code %lu", GetLastError());
        }
    }
    /* #endif							/* WIN32 */ */
}

/*
 * Initialize a shared latch that can be set from other processes. The latch
 * is initially owned by no-one; use OwnLatch to associate it with the
 * current process.
 *
 * InitSharedLatch needs to be called in postmaster before forking child
 * processes, usually right after initializing the shared memory block
 * containing the latch. (The Unix implementation doesn't actually require
 * that, but the Windows one does.) Because of this restriction, we have no
 * concurrency issues to worry about here.
 *
 * Note that other handles created in this module are never marked as
 * inheritable.  Thus we do not need to worry about cleaning up child
 * process references to postmaster-private latches or WaitEventSets.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitSharedLatch(latch: *mut Latch) {
    /* #ifdef WIN32 */
    #[cfg(windows)]
    {
        pg_func!(InitSharedLatch);
        let mut sa: SECURITY_ATTRIBUTES = core::mem::zeroed(); /* uninitialized in the C */

        /*
         * Set up security attributes to specify that the events are inherited.
         */
        ZeroMemory(&raw mut sa, size_of::<SECURITY_ATTRIBUTES>());
        sa.nLength = size_of::<SECURITY_ATTRIBUTES>() as _;
        sa.bInheritHandle = TRUE;

        (*latch).event = CreateEvent(&raw mut sa, TRUE, FALSE, null_mut());
        if (*latch).event.is_null() {
            elog!(ERROR, "CreateEvent failed: error code %lu", GetLastError());
        }
    }
    /* #endif */

    (*latch).is_set = false as sig_atomic_t;
    (*latch).maybe_sleeping = false as sig_atomic_t;
    (*latch).owner_pid = 0;
    (*latch).is_shared = true;
}

/*
 * Associate a shared latch with the current process, allowing it to
 * wait on the latch.
 *
 * Although there is a sanity check for latch-already-owned, we don't do
 * any sort of locking here, meaning that we could fail to detect the error
 * if two processes try to own the same latch at about the same time.  If
 * there is any risk of that, caller must provide an interlock to prevent it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn OwnLatch(latch: *mut Latch) {
    pg_func!(OwnLatch);
    let owner_pid: c_int;

    /* Sanity checks */
    Assert!((*latch).is_shared);

    owner_pid = (*latch).owner_pid;
    if owner_pid != 0 {
        elog!(PANIC, "latch already owned by PID %d", owner_pid);
    }

    (*latch).owner_pid = MyProcPid;
}

/*
 * Disown a shared latch currently owned by the current process.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DisownLatch(latch: *mut Latch) {
    Assert!((*latch).is_shared);
    Assert!((*latch).owner_pid == MyProcPid);

    (*latch).owner_pid = 0;
}

/*
 * Wait for a given latch to be set, or for postmaster death, or until timeout
 * is exceeded. 'wakeEvents' is a bitmask that specifies which of those events
 * to wait for. If the latch is already set (and WL_LATCH_SET is given), the
 * function returns immediately.
 *
 * The "timeout" is given in milliseconds. It must be >= 0 if WL_TIMEOUT flag
 * is given.  Although it is declared as "long", we don't actually support
 * timeouts longer than INT_MAX milliseconds.  Note that some extra overhead
 * is incurred when WL_TIMEOUT is given, so avoid using a timeout if possible.
 *
 * The latch must be owned by the current process, ie. it must be a
 * process-local latch initialized with InitLatch, or a shared latch
 * associated with the current process by calling OwnLatch.
 *
 * Returns bit mask indicating which condition(s) caused the wake-up. Note
 * that if multiple wake-up conditions are true, there is no guarantee that
 * we return all of them in one call, but we will return at least one.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WaitLatch(
    mut latch: *mut Latch,
    wakeEvents: c_int,
    timeout: c_long,
    wait_event_info: uint32,
) -> c_int {
    let mut event: MaybeUninit<WaitEvent> = MaybeUninit::uninit();

    /* Postmaster-managed callers must handle postmaster death somehow. */
    Assert!(
        !IsUnderPostmaster
            || (wakeEvents & WL_EXIT_ON_PM_DEATH) != 0
            || (wakeEvents & WL_POSTMASTER_DEATH) != 0
    );

    /*
     * Some callers may have a latch other than MyLatch, or no latch at all,
     * or want to handle postmaster death differently.  It's cheap to assign
     * those, so just do it every time.
     */
    if (wakeEvents & WL_LATCH_SET) == 0 {
        latch = null_mut();
    }
    ModifyWaitEvent(
        LatchWaitSet,
        LatchWaitSetLatchPos,
        WL_LATCH_SET as uint32,
        latch,
    );

    if IsUnderPostmaster {
        /* the int is converted to the uint32 parameter */
        ModifyWaitEvent(
            LatchWaitSet,
            LatchWaitSetPostmasterDeathPos,
            (wakeEvents & (WL_EXIT_ON_PM_DEATH | WL_POSTMASTER_DEATH)) as uint32,
            null_mut(),
        );
    }

    if WaitEventSetWait(
        LatchWaitSet,
        if (wakeEvents & WL_TIMEOUT) != 0 {
            timeout
        } else {
            -1
        },
        event.as_mut_ptr(),
        1,
        wait_event_info,
    ) == 0
    {
        WL_TIMEOUT
    } else {
        /* the uint32 is converted to the int result */
        (*event.as_ptr()).events as c_int
    }
}

/*
 * Like WaitLatch, but with an extra socket argument for WL_SOCKET_*
 * conditions.
 *
 * When waiting on a socket, EOF and error conditions always cause the socket
 * to be reported as readable/writable/connected, so that the caller can deal
 * with the condition.
 *
 * wakeEvents must include either WL_EXIT_ON_PM_DEATH for automatic exit
 * if the postmaster dies or WL_POSTMASTER_DEATH for a flag set in the
 * return value if the postmaster dies.  The latter is useful for rare cases
 * where some behavior other than immediate exit is needed.
 *
 * NB: These days this is just a wrapper around the WaitEventSet API. When
 * using a latch very frequently, consider creating a longer living
 * WaitEventSet instead; that's more efficient.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WaitLatchOrSocket(
    latch: *mut Latch,
    wakeEvents: c_int,
    sock: pgsocket,
    mut timeout: c_long,
    wait_event_info: uint32,
) -> c_int {
    let mut ret: c_int = 0;
    let rc: c_int;
    let mut event: MaybeUninit<WaitEvent> = MaybeUninit::uninit();
    let set: *mut WaitEventSet = CreateWaitEventSet(CurrentResourceOwner, 3);

    if (wakeEvents & WL_TIMEOUT) != 0 {
        Assert!(timeout >= 0);
    } else {
        timeout = -1;
    }

    if (wakeEvents & WL_LATCH_SET) != 0 {
        AddWaitEventToSet(
            set,
            WL_LATCH_SET as uint32,
            PGINVALID_SOCKET,
            latch,
            null_mut(),
        );
    }

    /* Postmaster-managed callers must handle postmaster death somehow. */
    Assert!(
        !IsUnderPostmaster
            || (wakeEvents & WL_EXIT_ON_PM_DEATH) != 0
            || (wakeEvents & WL_POSTMASTER_DEATH) != 0
    );

    if (wakeEvents & WL_POSTMASTER_DEATH) != 0 && IsUnderPostmaster {
        AddWaitEventToSet(
            set,
            WL_POSTMASTER_DEATH as uint32,
            PGINVALID_SOCKET,
            null_mut(),
            null_mut(),
        );
    }

    if (wakeEvents & WL_EXIT_ON_PM_DEATH) != 0 && IsUnderPostmaster {
        AddWaitEventToSet(
            set,
            WL_EXIT_ON_PM_DEATH as uint32,
            PGINVALID_SOCKET,
            null_mut(),
            null_mut(),
        );
    }

    if (wakeEvents & WL_SOCKET_MASK) != 0 {
        let ev: c_int;

        ev = wakeEvents & WL_SOCKET_MASK;
        /* the int is converted to the uint32 parameter */
        AddWaitEventToSet(set, ev as uint32, sock, null_mut(), null_mut());
    }

    rc = WaitEventSetWait(set, timeout, event.as_mut_ptr(), 1, wait_event_info);

    if rc == 0 {
        ret |= WL_TIMEOUT;
    } else {
        /* int |= uint32 is computed in uint32 and converted back to int */
        ret = (ret as uint32
            | ((*event.as_ptr()).events
                & (WL_LATCH_SET | WL_POSTMASTER_DEATH | WL_SOCKET_MASK) as uint32))
            as c_int;
    }

    FreeWaitEventSet(set);

    ret
}

/*
 * Sets a latch and wakes up anyone waiting on it.
 *
 * This is cheap if the latch is already set, otherwise not so much.
 *
 * NB: when calling this in a signal handler, be sure to save and restore
 * errno around it.  (That's standard practice in most signal handlers, of
 * course, but we used to omit it in handlers that only set a flag.)
 *
 * NB: this function is called from critical sections and signal handlers so
 * throwing an error is not a good idea.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetLatch(latch: *mut Latch) {
    /* #ifndef WIN32 */
    #[cfg(not(windows))]
    let owner_pid: pid_t;
    /* #else */
    #[cfg(windows)]
    let handle: HANDLE;
    /* #endif */

    /*
     * The memory barrier has to be placed here to ensure that any flag
     * variables possibly changed by this process have been flushed to main
     * memory, before we check/set is_set.
     */
    pg_memory_barrier();

    /* Quick exit if already set */
    if (*latch).is_set != 0 {
        return;
    }

    (*latch).is_set = true as sig_atomic_t;

    pg_memory_barrier();
    if (*latch).maybe_sleeping == 0 {
        return;
    }

    /* #ifndef WIN32 */
    #[cfg(not(windows))]
    {
        /*
         * See if anyone's waiting for the latch. It can be the current process if
         * we're in a signal handler. We use the self-pipe or SIGURG to ourselves
         * to wake up WaitEventSetWaitBlock() without races in that case. If it's
         * another process, send a signal.
         *
         * Fetch owner_pid only once, in case the latch is concurrently getting
         * owned or disowned. XXX: This assumes that pid_t is atomic, which isn't
         * guaranteed to be true! In practice, the effective range of pid_t fits
         * in a 32 bit integer, and so should be atomic. In the worst case, we
         * might end up signaling the wrong process. Even then, you're very
         * unlucky if a process with that bogus pid exists and belongs to
         * Postgres; and PG database processes should handle excess SIGUSR1
         * interrupts without a problem anyhow.
         *
         * Another sort of race condition that's possible here is for a new
         * process to own the latch immediately after we look, so we don't signal
         * it. This is okay so long as all callers of ResetLatch/WaitLatch follow
         * the standard coding convention of waiting at the bottom of their loops,
         * not the top, so that they'll correctly process latch-setting events
         * that happen before they enter the loop.
         */
        owner_pid = (*latch).owner_pid;
        if owner_pid == 0 {
            #[allow(clippy::needless_return)]
            return;
        } else if owner_pid == MyProcPid {
            WakeupMyProc();
        } else {
            WakeupOtherProc(owner_pid);
        }
    }

    /* #else */
    #[cfg(windows)]
    {
        /*
         * See if anyone's waiting for the latch. It can be the current process if
         * we're in a signal handler.
         *
         * Use a local variable here just in case somebody changes the event field
         * concurrently (which really should not happen).
         */
        handle = (*latch).event;
        if !handle.is_null() {
            SetEvent(handle);

            /*
             * Note that we silently ignore any errors. We might be in a signal
             * handler or other critical path where it's not safe to call elog().
             */
        }
    }
    /* #endif */
}

/*
 * Clear the latch. Calling WaitLatch after this will sleep, unless
 * the latch is set again before the WaitLatch call.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResetLatch(latch: *mut Latch) {
    /* Only the owner should reset the latch */
    Assert!((*latch).owner_pid == MyProcPid);
    Assert!((*latch).maybe_sleeping == false as sig_atomic_t);

    (*latch).is_set = false as sig_atomic_t;

    /*
     * Ensure that the write to is_set gets flushed to main memory before we
     * examine any flag variables.  Otherwise a concurrent SetLatch might
     * falsely conclude that it needn't signal us, even though we have missed
     * seeing some flag updates that SetLatch was supposed to inform us of.
     */
    pg_memory_barrier();
}
