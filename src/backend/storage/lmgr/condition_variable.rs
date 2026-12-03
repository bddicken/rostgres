/*-------------------------------------------------------------------------
 *
 * condition_variable.rs
 *	  Implementation of condition variables.  Condition variables provide
 *	  a way for one process to wait until a specific condition occurs,
 *	  without needing to know the specific identity of the process for
 *	  which they are waiting.  Waits for condition variables can be
 *	  interrupted, unlike LWLock waits.  Condition variables are safe
 *	  to use within dynamic shared memory segments.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/storage/lmgr/condition_variable.rs
 *
 * Ported from condition_variable.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::MaybeUninit;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(ConditionVariableInit(_));
pg_check_decl!(ConditionVariablePrepareToSleep(_));
pg_check_decl!(ConditionVariableSleep(_, _));
pg_check_decl!(ConditionVariableTimedSleep(_, _, _));
pg_check_decl!(ConditionVariableCancelSleep());
pg_check_decl!(ConditionVariableSignal(_));
pg_check_decl!(ConditionVariableBroadcast(_));

/* Initially, we are not prepared to sleep on any condition variable. */
static mut cv_sleep_target: *mut ConditionVariable = null_mut();

/*
 * Initialize a condition variable.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ConditionVariableInit(cv: *mut ConditionVariable) {
    SpinLockInit(&raw mut (*cv).mutex);
    proclist_init(&raw mut (*cv).wakeup);
}

/*
 * Prepare to wait on a given condition variable.
 *
 * This can optionally be called before entering a test/sleep loop.
 * Doing so is more efficient if we'll need to sleep at least once.
 * However, if the first test of the exit condition is likely to succeed,
 * it's more efficient to omit the ConditionVariablePrepareToSleep call.
 * See comments in ConditionVariableSleep for more detail.
 *
 * Caution: "before entering the loop" means you *must* test the exit
 * condition between calling ConditionVariablePrepareToSleep and calling
 * ConditionVariableSleep.  If that is inconvenient, omit calling
 * ConditionVariablePrepareToSleep.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ConditionVariablePrepareToSleep(cv: *mut ConditionVariable) {
    let pgprocno: c_int = MyProcNumber;

    /*
     * If some other sleep is already prepared, cancel it; this is necessary
     * because we have just one static variable tracking the prepared sleep,
     * and also only one cvWaitLink in our PGPROC.  It's okay to do this
     * because whenever control does return to the other test-and-sleep loop,
     * its ConditionVariableSleep call will just re-establish that sleep as
     * the prepared one.
     */
    if !cv_sleep_target.is_null() {
        ConditionVariableCancelSleep();
    }

    /* Record the condition variable on which we will sleep. */
    cv_sleep_target = cv;

    /* Add myself to the wait queue. */
    SpinLockAcquire(&raw mut (*cv).mutex);
    proclist_push_tail!(&raw mut (*cv).wakeup, pgprocno, cvWaitLink);
    SpinLockRelease(&raw mut (*cv).mutex);
}

/*
 * Wait for the given condition variable to be signaled.
 *
 * This should be called in a predicate loop that tests for a specific exit
 * condition and otherwise sleeps, like so:
 *
 *	 ConditionVariablePrepareToSleep(cv);  // optional
 *	 while (condition for which we are waiting is not true)
 *		 ConditionVariableSleep(cv, wait_event_info);
 *	 ConditionVariableCancelSleep();
 *
 * wait_event_info should be a value from one of the WaitEventXXX enums
 * defined in pgstat.h.  This controls the contents of pg_stat_activity's
 * wait_event_type and wait_event columns while waiting.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ConditionVariableSleep(
    cv: *mut ConditionVariable,
    wait_event_info: uint32,
) {
    let _ = ConditionVariableTimedSleep(cv, -1 /* no timeout */, wait_event_info);
}

/*
 * Wait for a condition variable to be signaled or a timeout to be reached.
 *
 * The "timeout" is given in milliseconds.
 *
 * Returns true when timeout expires, otherwise returns false.
 *
 * See ConditionVariableSleep() for general usage.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ConditionVariableTimedSleep(
    cv: *mut ConditionVariable,
    timeout: c_long,
    wait_event_info: uint32,
) -> bool {
    let mut cur_timeout: c_long = -1;
    let mut start_time: MaybeUninit<instr_time> = MaybeUninit::uninit();
    let mut cur_time: MaybeUninit<instr_time> = MaybeUninit::uninit();
    let wait_events: c_int;

    /*
     * If the caller didn't prepare to sleep explicitly, then do so now and
     * return immediately.  The caller's predicate loop should immediately
     * call again if its exit condition is not yet met.  This will result in
     * the exit condition being tested twice before we first sleep.  The extra
     * test can be prevented by calling ConditionVariablePrepareToSleep(cv)
     * first.  Whether it's worth doing that depends on whether you expect the
     * exit condition to be met initially, in which case skipping the prepare
     * is recommended because it avoids manipulations of the wait list, or not
     * met initially, in which case preparing first is better because it
     * avoids one extra test of the exit condition.
     *
     * If we are currently prepared to sleep on some other CV, we just cancel
     * that and prepare this one; see ConditionVariablePrepareToSleep.
     */
    if cv_sleep_target != cv {
        ConditionVariablePrepareToSleep(cv);
        return false;
    }

    /*
     * Record the current time so that we can calculate the remaining timeout
     * if we are woken up spuriously.
     */
    if timeout >= 0 {
        INSTR_TIME_SET_CURRENT(start_time.as_mut_ptr());
        Assert!(timeout >= 0 && timeout <= pg_sys::libc::INT_MAX as c_long);
        cur_timeout = timeout;
        wait_events = WL_LATCH_SET | WL_TIMEOUT | WL_EXIT_ON_PM_DEATH;
    } else {
        wait_events = WL_LATCH_SET | WL_EXIT_ON_PM_DEATH;
    }

    loop {
        let mut done: bool = false;

        /*
         * Wait for latch to be set.  (If we're awakened for some other
         * reason, the code below will cope anyway.)
         */
        let _ = WaitLatch(MyLatch, wait_events, cur_timeout, wait_event_info);

        /* Reset latch before examining the state of the wait list. */
        ResetLatch(MyLatch);

        /*
         * If this process has been taken out of the wait list, then we know
         * that it has been signaled by ConditionVariableSignal (or
         * ConditionVariableBroadcast), so we should return to the caller. But
         * that doesn't guarantee that the exit condition is met, only that we
         * ought to check it.  So we must put the process back into the wait
         * list, to ensure we don't miss any additional wakeup occurring while
         * the caller checks its exit condition.  We can take ourselves out of
         * the wait list only when the caller calls
         * ConditionVariableCancelSleep.
         *
         * If we're still in the wait list, then the latch must have been set
         * by something other than ConditionVariableSignal; though we don't
         * guarantee not to return spuriously, we'll avoid this obvious case.
         */
        SpinLockAcquire(&raw mut (*cv).mutex);
        if !proclist_contains!(&raw const (*cv).wakeup, MyProcNumber, cvWaitLink) {
            done = true;
            proclist_push_tail!(&raw mut (*cv).wakeup, MyProcNumber, cvWaitLink);
        }
        SpinLockRelease(&raw mut (*cv).mutex);

        /*
         * Check for interrupts, and return spuriously if that caused the
         * current sleep target to change (meaning that interrupt handler code
         * waited for a different condition variable).
         */
        CHECK_FOR_INTERRUPTS();
        if cv != cv_sleep_target {
            done = true;
        }

        /* We were signaled, so return */
        if done {
            return false;
        }

        /* If we're not done, update cur_timeout for next iteration */
        if timeout >= 0 {
            INSTR_TIME_SET_CURRENT(cur_time.as_mut_ptr());
            INSTR_TIME_SUBTRACT(cur_time.as_mut_ptr(), *start_time.as_ptr());
            /*
             * The (long) conversion of the elapsed milliseconds, a double, is
             * in range: it is the time spent in this loop.  long - long
             * wraps as -fwrapv.
             */
            cur_timeout =
                timeout.wrapping_sub(INSTR_TIME_GET_MILLISEC(*cur_time.as_ptr()) as c_long);

            /* Have we crossed the timeout threshold? */
            if cur_timeout <= 0 {
                return true;
            }
        }
    }
}

/*
 * Cancel any pending sleep operation.
 *
 * We just need to remove ourselves from the wait queue of any condition
 * variable for which we have previously prepared a sleep.
 *
 * Do nothing if nothing is pending; this allows this function to be called
 * during transaction abort to clean up any unfinished CV sleep.
 *
 * Return true if we've been signaled.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ConditionVariableCancelSleep() -> bool {
    let cv: *mut ConditionVariable = cv_sleep_target;
    let mut signaled: bool = false;

    if cv.is_null() {
        return false;
    }

    SpinLockAcquire(&raw mut (*cv).mutex);
    if proclist_contains!(&raw const (*cv).wakeup, MyProcNumber, cvWaitLink) {
        proclist_delete!(&raw mut (*cv).wakeup, MyProcNumber, cvWaitLink);
    } else {
        signaled = true;
    }
    SpinLockRelease(&raw mut (*cv).mutex);

    cv_sleep_target = null_mut();

    signaled
}

/*
 * Wake up the oldest process sleeping on the CV, if there is any.
 *
 * Note: it's difficult to tell whether this has any real effect: we know
 * whether we took an entry off the list, but the entry might only be a
 * sentinel.  Hence, think twice before proposing that this should return
 * a flag telling whether it woke somebody.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ConditionVariableSignal(cv: *mut ConditionVariable) {
    let mut proc: *mut PGPROC = null_mut();

    /* Remove the first process from the wakeup queue (if any). */
    SpinLockAcquire(&raw mut (*cv).mutex);
    if !proclist_is_empty(&raw const (*cv).wakeup) {
        proc = proclist_pop_head_node!(&raw mut (*cv).wakeup, cvWaitLink);
    }
    SpinLockRelease(&raw mut (*cv).mutex);

    /* If we found someone sleeping, set their latch to wake them up. */
    if !proc.is_null() {
        SetLatch(&raw mut (*proc).procLatch);
    }
}

/*
 * Wake up all processes sleeping on the given CV.
 *
 * This guarantees to wake all processes that were sleeping on the CV
 * at time of call, but processes that add themselves to the list mid-call
 * will typically not get awakened.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ConditionVariableBroadcast(cv: *mut ConditionVariable) {
    let pgprocno: c_int = MyProcNumber;
    let mut proc: *mut PGPROC = null_mut();
    let mut have_sentinel: bool = false;

    /*
     * In some use-cases, it is common for awakened processes to immediately
     * re-queue themselves.  If we just naively try to reduce the wakeup list
     * to empty, we'll get into a potentially-indefinite loop against such a
     * process.  The semantics we really want are just to be sure that we have
     * wakened all processes that were in the list at entry.  We can use our
     * own cvWaitLink as a sentinel to detect when we've finished.
     *
     * A seeming flaw in this approach is that someone else might signal the
     * CV and in doing so remove our sentinel entry.  But that's fine: since
     * CV waiters are always added and removed in order, that must mean that
     * every previous waiter has been wakened, so we're done.  We'll get an
     * extra "set" on our latch from the someone else's signal, which is
     * slightly inefficient but harmless.
     *
     * We can't insert our cvWaitLink as a sentinel if it's already in use in
     * some other proclist.  While that's not expected to be true for typical
     * uses of this function, we can deal with it by simply canceling any
     * prepared CV sleep.  The next call to ConditionVariableSleep will take
     * care of re-establishing the lost state.
     */
    if !cv_sleep_target.is_null() {
        ConditionVariableCancelSleep();
    }

    /*
     * Inspect the state of the queue.  If it's empty, we have nothing to do.
     * If there's exactly one entry, we need only remove and signal that
     * entry.  Otherwise, remove the first entry and insert our sentinel.
     */
    SpinLockAcquire(&raw mut (*cv).mutex);
    /* While we're here, let's assert we're not in the list. */
    Assert!(!proclist_contains!(
        &raw const (*cv).wakeup,
        pgprocno,
        cvWaitLink
    ));

    if !proclist_is_empty(&raw const (*cv).wakeup) {
        proc = proclist_pop_head_node!(&raw mut (*cv).wakeup, cvWaitLink);
        if !proclist_is_empty(&raw const (*cv).wakeup) {
            proclist_push_tail!(&raw mut (*cv).wakeup, pgprocno, cvWaitLink);
            have_sentinel = true;
        }
    }
    SpinLockRelease(&raw mut (*cv).mutex);

    /* Awaken first waiter, if there was one. */
    if !proc.is_null() {
        SetLatch(&raw mut (*proc).procLatch);
    }

    while have_sentinel {
        /*
         * Each time through the loop, remove the first wakeup list entry, and
         * signal it unless it's our sentinel.  Repeat as long as the sentinel
         * remains in the list.
         *
         * Notice that if someone else removes our sentinel, we will waken one
         * additional process before exiting.  That's intentional, because if
         * someone else signals the CV, they may be intending to waken some
         * third process that added itself to the list after we added the
         * sentinel.  Better to give a spurious wakeup (which should be
         * harmless beyond wasting some cycles) than to lose a wakeup.
         */
        proc = null_mut();
        SpinLockAcquire(&raw mut (*cv).mutex);
        if !proclist_is_empty(&raw const (*cv).wakeup) {
            proc = proclist_pop_head_node!(&raw mut (*cv).wakeup, cvWaitLink);
        }
        have_sentinel = proclist_contains!(&raw const (*cv).wakeup, pgprocno, cvWaitLink);
        SpinLockRelease(&raw mut (*cv).mutex);

        if !proc.is_null() && proc != MyProc {
            SetLatch(&raw mut (*proc).procLatch);
        }
    }
}
