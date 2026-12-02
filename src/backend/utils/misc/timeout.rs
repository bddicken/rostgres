/*-------------------------------------------------------------------------
 *
 * timeout.rs
 *	  Routines to multiplex SIGALRM interrupts for multiple timeout reasons.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/misc/timeout.rs
 *
 * Ported from timeout.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * The C declares alarm_enabled, signal_pending, signal_due_at,
 * num_active_timeouts, the elements of active_timeouts[] and the active and
 * indicator fields of each timeout_params volatile, because the signal
 * handler changes them.  Each of them is read with read_volatile and written
 * with write_volatile, once at each place the C reads or writes it, so that
 * every access is a load or store of its own, in the C's order.  The other
 * statics and fields are plain, as in the C.
 *
 * all_timeouts[id] and active_timeouts[i] are addressed through
 * all_timeouts_at() and active_timeouts_at(), which compute the element's
 * address as the C does, without a bounds check (a check would panic where
 * the C does not test).
 */

use core::ffi::*;
use core::mem::size_of;
use core::ptr::{null_mut, read_volatile, write_volatile};

use pg_sys::*;

pg_check_decl!(InitializeTimeouts());
pg_check_decl!(RegisterTimeout(_, _));
pg_check_decl!(reschedule_timeouts());
pg_check_decl!(enable_timeout_after(_, _));
pg_check_decl!(enable_timeout_every(_, _, _));
pg_check_decl!(enable_timeout_at(_, _));
pg_check_decl!(enable_timeouts(_, _));
pg_check_decl!(disable_timeout(_, _));
pg_check_decl!(disable_timeouts(_, _));
pg_check_decl!(disable_all_timeouts(_));
pg_check_decl!(get_timeout_active(_));
pg_check_decl!(get_timeout_indicator(_, _));
pg_check_decl!(get_timeout_start_time(_));
pg_check_decl!(get_timeout_finish_time(_));

/* Data about any one timeout reason */
#[repr(C)]
#[derive(Clone, Copy)]
struct timeout_params {
    index: TimeoutId, /* identifier of timeout reason */

    /* volatile because these may be changed from the signal handler */
    active: bool,    /* true if timeout is in active_timeouts[] */
    indicator: bool, /* true if timeout has occurred */

    /* callback function for timeout, or NULL if timeout not registered */
    timeout_handler: timeout_handler_proc,

    start_time: TimestampTz, /* time that timeout was last activated */
    fin_time: TimestampTz,   /* time it is, or was last, due to fire */
    interval_in_ms: c_int,   /* time between firings, or 0 if just once */
}

/* the zero value of a static timeout_params */
const TIMEOUT_PARAMS_ZERO: timeout_params = timeout_params {
    index: 0,
    active: false,
    indicator: false,
    timeout_handler: None,
    start_time: 0,
    fin_time: 0,
    interval_in_ms: 0,
};

/*
 * List of possible timeout reasons in the order of enum TimeoutId.
 */
static mut all_timeouts: [timeout_params; MAX_TIMEOUTS as usize] =
    [TIMEOUT_PARAMS_ZERO; MAX_TIMEOUTS as usize];
static mut all_timeouts_initialized: bool = false;

/*
 * List of active timeouts ordered by their fin_time and priority.
 * This list is subject to change by the interrupt handler, so it's volatile.
 */
static mut num_active_timeouts: c_int = 0;
static mut active_timeouts: [*mut timeout_params; MAX_TIMEOUTS as usize] =
    [null_mut(); MAX_TIMEOUTS as usize];

/*
 * Flag controlling whether the signal handler is allowed to do anything.
 * This is useful to avoid race conditions with the handler.  Note in
 * particular that this lets us make changes in the data structures without
 * tediously disabling and re-enabling the timer signal.  Most of the time,
 * no interrupt would happen anyway during such critical sections, but if
 * one does, this rule ensures it's safe.  Leaving the signal enabled across
 * multiple operations can greatly reduce the number of kernel calls we make,
 * too.  See comments in schedule_alarm() about that.
 *
 * We leave this "false" when we're not expecting interrupts, just in case.
 */
static mut alarm_enabled: sig_atomic_t = false as sig_atomic_t;

/* #define disable_alarm() (alarm_enabled = false) */
#[inline(always)]
unsafe fn disable_alarm() {
    write_volatile(&raw mut alarm_enabled, false as sig_atomic_t);
}

/* #define enable_alarm()	(alarm_enabled = true) */
#[inline(always)]
unsafe fn enable_alarm() {
    write_volatile(&raw mut alarm_enabled, true as sig_atomic_t);
}

/*
 * State recording if and when we next expect the interrupt to fire.
 * (signal_due_at is valid only when signal_pending is true.)
 * Note that the signal handler will unconditionally reset signal_pending to
 * false, so that can change asynchronously even when alarm_enabled is false.
 */
static mut signal_pending: sig_atomic_t = false as sig_atomic_t;
static mut signal_due_at: TimestampTz = 0;

/* &all_timeouts[id] */
#[inline(always)]
unsafe fn all_timeouts_at(id: TimeoutId) -> *mut timeout_params {
    (&raw mut all_timeouts)
        .cast::<timeout_params>()
        .add(id as usize)
}

/* &active_timeouts[i] */
#[inline(always)]
unsafe fn active_timeouts_at(i: c_int) -> *mut *mut timeout_params {
    (&raw mut active_timeouts)
        .cast::<*mut timeout_params>()
        .offset(i as isize)
}

/*****************************************************************************
 * Internal helper functions
 *
 * For all of these, it is caller's responsibility to protect them from
 * interruption by the signal handler.  Generally, call disable_alarm()
 * first to prevent interruption, then update state, and last call
 * schedule_alarm(), which will re-enable the signal handler if needed.
 *****************************************************************************/

/*
 * Find the index of a given timeout reason in the active array.
 * If it's not there, return -1.
 */
unsafe fn find_active_timeout(id: TimeoutId) -> c_int {
    let mut i: c_int;

    i = 0;
    while i < read_volatile(&raw const num_active_timeouts) {
        if (*read_volatile(active_timeouts_at(i))).index == id {
            return i;
        }
        i += 1;
    }

    -1
}

/*
 * Insert specified timeout reason into the list of active timeouts
 * at the given index.
 */
unsafe fn insert_timeout(id: TimeoutId, index: c_int) {
    pg_func!(insert_timeout);
    let mut i: c_int;

    if index < 0 || index > read_volatile(&raw const num_active_timeouts) {
        elog!(
            FATAL,
            "timeout index %d out of range 0..%d",
            index,
            read_volatile(&raw const num_active_timeouts)
        );
    }

    Assert!(!read_volatile(&raw const (*all_timeouts_at(id)).active));
    write_volatile(&raw mut (*all_timeouts_at(id)).active, true);

    i = read_volatile(&raw const num_active_timeouts) - 1;
    while i >= index {
        write_volatile(
            active_timeouts_at(i + 1),
            read_volatile(active_timeouts_at(i)),
        );
        i -= 1;
    }

    write_volatile(active_timeouts_at(index), all_timeouts_at(id));

    write_volatile(
        &raw mut num_active_timeouts,
        read_volatile(&raw const num_active_timeouts) + 1,
    );
}

/*
 * Remove the index'th element from the timeout list.
 */
unsafe fn remove_timeout_index(index: c_int) {
    pg_func!(remove_timeout_index);
    let mut i: c_int;

    if index < 0 || index >= read_volatile(&raw const num_active_timeouts) {
        elog!(
            FATAL,
            "timeout index %d out of range 0..%d",
            index,
            read_volatile(&raw const num_active_timeouts) - 1
        );
    }

    Assert!(read_volatile(
        &raw const (*read_volatile(active_timeouts_at(index))).active
    ));
    write_volatile(
        &raw mut (*read_volatile(active_timeouts_at(index))).active,
        false,
    );

    i = index + 1;
    while i < read_volatile(&raw const num_active_timeouts) {
        write_volatile(
            active_timeouts_at(i - 1),
            read_volatile(active_timeouts_at(i)),
        );
        i += 1;
    }

    write_volatile(
        &raw mut num_active_timeouts,
        read_volatile(&raw const num_active_timeouts) - 1,
    );
}

/*
 * Enable the specified timeout reason
 */
unsafe fn enable_timeout(
    id: TimeoutId,
    now: TimestampTz,
    fin_time: TimestampTz,
    interval_in_ms: c_int,
) {
    let mut i: c_int;

    /* Assert request is sane */
    Assert!(all_timeouts_initialized);
    Assert!((*all_timeouts_at(id)).timeout_handler.is_some());

    /*
     * If this timeout was already active, momentarily disable it.  We
     * interpret the call as a directive to reschedule the timeout.
     */
    if read_volatile(&raw const (*all_timeouts_at(id)).active) {
        remove_timeout_index(find_active_timeout(id));
    }

    /*
     * Find out the index where to insert the new timeout.  We sort by
     * fin_time, and for equal fin_time by priority.
     */
    i = 0;
    while i < read_volatile(&raw const num_active_timeouts) {
        let old_timeout: *mut timeout_params = read_volatile(active_timeouts_at(i));

        if fin_time < (*old_timeout).fin_time {
            break;
        }
        if fin_time == (*old_timeout).fin_time && id < (*old_timeout).index {
            break;
        }
        i += 1;
    }

    /*
     * Mark the timeout active, and insert it into the active list.
     */
    write_volatile(&raw mut (*all_timeouts_at(id)).indicator, false);
    (*all_timeouts_at(id)).start_time = now;
    (*all_timeouts_at(id)).fin_time = fin_time;
    (*all_timeouts_at(id)).interval_in_ms = interval_in_ms;

    insert_timeout(id, i);
}

/*
 * Schedule alarm for the next active timeout, if any
 *
 * We assume the caller has obtained the current time, or a close-enough
 * approximation.  (It's okay if a tick or two has passed since "now", or
 * if a little more time elapses before we reach the kernel call; that will
 * cause us to ask for an interrupt a tick or two later than the nearest
 * timeout, which is no big deal.  Passing a "now" value that's in the future
 * would be bad though.)
 */
unsafe fn schedule_alarm(now: TimestampTz) {
    pg_func!(schedule_alarm);
    if read_volatile(&raw const num_active_timeouts) > 0 {
        /* uninitialized in the C (MemSet below) */
        let mut timeval: itimerval = core::mem::zeroed();
        let nearest_timeout: TimestampTz;
        let mut secs: c_long = 0;
        let mut usecs: c_int = 0;

        MemSet(&raw mut timeval, 0, size_of::<itimerval>());

        /*
         * If we think there's a signal pending, but current time is more than
         * 10ms past when the signal was due, then assume that the timeout
         * request got lost somehow; clear signal_pending so that we'll reset
         * the interrupt request below.  (10ms corresponds to the worst-case
         * timeout granularity on modern systems.)  It won't hurt us if the
         * interrupt does manage to fire between now and when we reach the
         * setitimer() call.
         */
        if read_volatile(&raw const signal_pending) != 0
            && now > read_volatile(&raw const signal_due_at).wrapping_add(10 * 1000)
        {
            write_volatile(&raw mut signal_pending, false as sig_atomic_t);
        }

        /*
         * Get the time remaining till the nearest pending timeout.  If it is
         * negative, assume that we somehow missed an interrupt, and clear
         * signal_pending.  This gives us another chance to recover if the
         * kernel drops a timeout request for some reason.
         */
        nearest_timeout = (*read_volatile(active_timeouts_at(0))).fin_time;
        if now > nearest_timeout {
            write_volatile(&raw mut signal_pending, false as sig_atomic_t);
            /* force an interrupt as soon as possible */
            secs = 0;
            usecs = 1;
        } else {
            TimestampDifference(now, nearest_timeout, &raw mut secs, &raw mut usecs);

            /*
             * It's possible that the difference is less than a microsecond;
             * ensure we don't cancel, rather than set, the interrupt.
             */
            if secs == 0 && usecs == 0 {
                usecs = 1;
            }
        }

        /* time_t and suseconds_t: the types of the platform's struct timeval */
        timeval.it_value.tv_sec = secs as _;
        timeval.it_value.tv_usec = usecs as _;

        /*
         * We must enable the signal handler before calling setitimer(); if we
         * did it in the other order, we'd have a race condition wherein the
         * interrupt could occur before we can set alarm_enabled, so that the
         * signal handler would fail to do anything.
         *
         * Because we didn't bother to disable the timer in disable_alarm(),
         * it's possible that a previously-set interrupt will fire between
         * enable_alarm() and setitimer().  This is safe, however.  There are
         * two possible outcomes:
         *
         * 1. The signal handler finds nothing to do (because the nearest
         * timeout event is still in the future).  It will re-set the timer
         * and return.  Then we'll overwrite the timer value with a new one.
         * This will mean that the timer fires a little later than we
         * intended, but only by the amount of time it takes for the signal
         * handler to do nothing useful, which shouldn't be much.
         *
         * 2. The signal handler executes and removes one or more timeout
         * events.  When it returns, either the queue is now empty or the
         * frontmost event is later than the one we looked at above.  So we'll
         * overwrite the timer value with one that is too soon (plus or minus
         * the signal handler's execution time), causing a useless interrupt
         * to occur.  But the handler will then re-set the timer and
         * everything will still work as expected.
         *
         * Since these cases are of very low probability (the window here
         * being quite narrow), it's not worth adding cycles to the mainline
         * code to prevent occasional wasted interrupts.
         */
        enable_alarm();

        /*
         * If there is already an interrupt pending that's at or before the
         * needed time, we need not do anything more.  The signal handler will
         * do the right thing in the first case, and re-schedule the interrupt
         * for later in the second case.  It might seem that the extra
         * interrupt is wasted work, but it's not terribly much work, and this
         * method has very significant advantages in the common use-case where
         * we repeatedly set a timeout that we don't expect to reach and then
         * cancel it.  Instead of invoking setitimer() every time the timeout
         * is set or canceled, we perform one interrupt and a re-scheduling
         * setitimer() call at intervals roughly equal to the timeout delay.
         * For example, with statement_timeout = 1s and a throughput of
         * thousands of queries per second, this method requires an interrupt
         * and setitimer() call roughly once a second, rather than thousands
         * of setitimer() calls per second.
         *
         * Because of the possible passage of time between when we obtained
         * "now" and when we reach setitimer(), the kernel's opinion of when
         * to trigger the interrupt is likely to be a bit later than
         * signal_due_at.  That's fine, for the same reasons described above.
         */
        if read_volatile(&raw const signal_pending) != 0
            && nearest_timeout >= read_volatile(&raw const signal_due_at)
        {
            return;
        }

        /*
         * As with calling enable_alarm(), we must set signal_pending *before*
         * calling setitimer(); if we did it after, the signal handler could
         * trigger before we set it, leaving us with a false opinion that a
         * signal is still coming.
         *
         * Other race conditions involved with setting/checking signal_pending
         * are okay, for the reasons described above.  One additional point is
         * that the signal handler could fire after we set signal_due_at, but
         * still before the setitimer() call.  Then the handler could
         * overwrite signal_due_at with a value it computes, which will be the
         * same as or perhaps later than what we just computed.  After we
         * perform setitimer(), the net effect would be that signal_due_at
         * gives a time later than when the interrupt will really happen;
         * which is a safe situation.
         */
        write_volatile(&raw mut signal_due_at, nearest_timeout);
        write_volatile(&raw mut signal_pending, true as sig_atomic_t);

        /* Set the alarm timer */
        if setitimer(ITIMER_REAL as c_int, &raw const timeval, null_mut()) != 0 {
            /*
             * Clearing signal_pending here is a bit pro forma, but not
             * entirely so, since something in the FATAL exit path could try
             * to use timeout facilities.
             */
            write_volatile(&raw mut signal_pending, false as sig_atomic_t);
            elog!(FATAL, "could not enable SIGALRM timer: %m");
        }
    }
}

/*****************************************************************************
 * Signal handler
 *****************************************************************************/

/*
 * Signal handler for SIGALRM
 *
 * Process any active timeout reasons and then reschedule the interrupt
 * as needed.
 */
unsafe extern "C" fn handle_sig_alarm(
    _postgres_signal_arg: c_int,
    _pg_siginfo: *const pg_signal_info,
) {
    /*
     * Bump the holdoff counter, to make sure nothing we call will process
     * interrupts directly. No timeout handler should do that, but these
     * failures are hard to debug, so better be sure.
     */
    HOLD_INTERRUPTS();

    /*
     * SIGALRM is always cause for waking anything waiting on the process
     * latch.
     */
    SetLatch(MyLatch);

    /*
     * Always reset signal_pending, even if !alarm_enabled, since indeed no
     * signal is now pending.
     */
    write_volatile(&raw mut signal_pending, false as sig_atomic_t);

    /*
     * Fire any pending timeouts, but only if we're enabled to do so.
     */
    if read_volatile(&raw const alarm_enabled) != 0 {
        /*
         * Disable alarms, just in case this platform allows signal handlers
         * to interrupt themselves.  schedule_alarm() will re-enable if
         * appropriate.
         */
        disable_alarm();

        if read_volatile(&raw const num_active_timeouts) > 0 {
            let mut now: TimestampTz = GetCurrentTimestamp();

            /* While the first pending timeout has been reached ... */
            while read_volatile(&raw const num_active_timeouts) > 0
                && now >= (*read_volatile(active_timeouts_at(0))).fin_time
            {
                let this_timeout: *mut timeout_params = read_volatile(active_timeouts_at(0));

                /* Remove it from the active list */
                remove_timeout_index(0);

                /* Mark it as fired */
                write_volatile(&raw mut (*this_timeout).indicator, true);

                /* And call its handler function */
                (*this_timeout).timeout_handler.unwrap_unchecked()();

                /* If it should fire repeatedly, re-enable it. */
                if (*this_timeout).interval_in_ms > 0 {
                    let mut new_fin_time: TimestampTz;

                    /*
                     * To guard against drift, schedule the next instance of
                     * the timeout based on the intended firing time rather
                     * than the actual firing time. But if the timeout was so
                     * late that we missed an entire cycle, fall back to
                     * scheduling based on the actual firing time.
                     */
                    new_fin_time = TimestampTzPlusMilliseconds(
                        (*this_timeout).fin_time,
                        (*this_timeout).interval_in_ms as int64,
                    );
                    if new_fin_time < now {
                        new_fin_time = TimestampTzPlusMilliseconds(
                            now,
                            (*this_timeout).interval_in_ms as int64,
                        );
                    }
                    enable_timeout(
                        (*this_timeout).index,
                        now,
                        new_fin_time,
                        (*this_timeout).interval_in_ms,
                    );
                }

                /*
                 * The handler might not take negligible time (CheckDeadLock
                 * for instance isn't too cheap), so let's update our idea of
                 * "now" after each one.
                 */
                now = GetCurrentTimestamp();
            }

            /* Done firing timeouts, so reschedule next interrupt if any */
            schedule_alarm(now);
        }
    }

    RESUME_INTERRUPTS();
}

/*****************************************************************************
 * Public API
 *****************************************************************************/

/*
 * Initialize timeout module.
 *
 * This must be called in every process that wants to use timeouts.
 *
 * If the process was forked from another one that was also using this
 * module, be sure to call this before re-enabling signals; else handlers
 * meant to run in the parent process might get invoked in this one.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitializeTimeouts() {
    let mut i: c_int;

    /* Initialize, or re-initialize, all local state */
    disable_alarm();

    write_volatile(&raw mut num_active_timeouts, 0);

    i = 0;
    while i < MAX_TIMEOUTS as c_int {
        (*all_timeouts_at(i as TimeoutId)).index = i as TimeoutId;
        write_volatile(&raw mut (*all_timeouts_at(i as TimeoutId)).active, false);
        write_volatile(&raw mut (*all_timeouts_at(i as TimeoutId)).indicator, false);
        (*all_timeouts_at(i as TimeoutId)).timeout_handler = None;
        (*all_timeouts_at(i as TimeoutId)).start_time = 0;
        (*all_timeouts_at(i as TimeoutId)).fin_time = 0;
        (*all_timeouts_at(i as TimeoutId)).interval_in_ms = 0;
        i += 1;
    }

    all_timeouts_initialized = true;

    /* Now establish the signal handler */
    pqsignal(SIGALRM as c_int, Some(handle_sig_alarm));
}

/*
 * Register a timeout reason
 *
 * For predefined timeouts, this just registers the callback function.
 *
 * For user-defined timeouts, pass id == USER_TIMEOUT; we then allocate and
 * return a timeout ID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RegisterTimeout(
    mut id: TimeoutId,
    handler: timeout_handler_proc,
) -> TimeoutId {
    pg_func!(RegisterTimeout);
    Assert!(all_timeouts_initialized);

    /* There's no need to disable the signal handler here. */

    if id >= USER_TIMEOUT {
        /* Allocate a user-defined timeout reason */
        id = USER_TIMEOUT;
        while id < MAX_TIMEOUTS {
            if (*all_timeouts_at(id)).timeout_handler.is_none() {
                break;
            }
            id += 1;
        }
        if id >= MAX_TIMEOUTS {
            ereport!(
                FATAL,
                errcode(ERRCODE_CONFIGURATION_LIMIT_EXCEEDED),
                errmsg!("cannot add more timeout reasons")
            );
        }
    }

    Assert!((*all_timeouts_at(id)).timeout_handler.is_none());

    (*all_timeouts_at(id)).timeout_handler = handler;

    id
}

/*
 * Reschedule any pending SIGALRM interrupt.
 *
 * This can be used during error recovery in case query cancel resulted in loss
 * of a SIGALRM event (due to longjmp'ing out of handle_sig_alarm before it
 * could do anything).  But note it's not necessary if any of the public
 * enable_ or disable_timeout functions are called in the same area, since
 * those all do schedule_alarm() internally if needed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn reschedule_timeouts() {
    /* For flexibility, allow this to be called before we're initialized. */
    if !all_timeouts_initialized {
        return;
    }

    /* Disable timeout interrupts for safety. */
    disable_alarm();

    /* Reschedule the interrupt, if any timeouts remain active. */
    if read_volatile(&raw const num_active_timeouts) > 0 {
        schedule_alarm(GetCurrentTimestamp());
    }
}

/*
 * Enable the specified timeout to fire after the specified delay.
 *
 * Delay is given in milliseconds.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn enable_timeout_after(id: TimeoutId, delay_ms: c_int) {
    let now: TimestampTz;
    let fin_time: TimestampTz;

    /* Disable timeout interrupts for safety. */
    disable_alarm();

    /* Queue the timeout at the appropriate time. */
    now = GetCurrentTimestamp();
    fin_time = TimestampTzPlusMilliseconds(now, delay_ms as int64);
    enable_timeout(id, now, fin_time, 0);

    /* Set the timer interrupt. */
    schedule_alarm(now);
}

/*
 * Enable the specified timeout to fire periodically, with the specified
 * delay as the time between firings.
 *
 * Delay is given in milliseconds.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn enable_timeout_every(
    id: TimeoutId,
    fin_time: TimestampTz,
    delay_ms: c_int,
) {
    let now: TimestampTz;

    /* Disable timeout interrupts for safety. */
    disable_alarm();

    /* Queue the timeout at the appropriate time. */
    now = GetCurrentTimestamp();
    enable_timeout(id, now, fin_time, delay_ms);

    /* Set the timer interrupt. */
    schedule_alarm(now);
}

/*
 * Enable the specified timeout to fire at the specified time.
 *
 * This is provided to support cases where there's a reason to calculate
 * the timeout by reference to some point other than "now".  If there isn't,
 * use enable_timeout_after(), to avoid calling GetCurrentTimestamp() twice.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn enable_timeout_at(id: TimeoutId, fin_time: TimestampTz) {
    let now: TimestampTz;

    /* Disable timeout interrupts for safety. */
    disable_alarm();

    /* Queue the timeout at the appropriate time. */
    now = GetCurrentTimestamp();
    enable_timeout(id, now, fin_time, 0);

    /* Set the timer interrupt. */
    schedule_alarm(now);
}

/*
 * Enable multiple timeouts at once.
 *
 * This works like calling enable_timeout_after() and/or enable_timeout_at()
 * multiple times.  Use this to reduce the number of GetCurrentTimestamp()
 * and setitimer() calls needed to establish multiple timeouts.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn enable_timeouts(timeouts: *const EnableTimeoutParams, count: c_int) {
    pg_func!(enable_timeouts);
    let now: TimestampTz;
    let mut i: c_int;

    /* Disable timeout interrupts for safety. */
    disable_alarm();

    /* Queue the timeout(s) at the appropriate times. */
    now = GetCurrentTimestamp();

    i = 0;
    while i < count {
        let id: TimeoutId = (*timeouts.offset(i as isize)).id;
        let fin_time: TimestampTz;

        match (*timeouts.offset(i as isize)).type_ {
            TMPARAM_AFTER => {
                fin_time = TimestampTzPlusMilliseconds(
                    now,
                    (*timeouts.offset(i as isize)).delay_ms as int64,
                );
                enable_timeout(id, now, fin_time, 0);
            }

            TMPARAM_AT => {
                enable_timeout(id, now, (*timeouts.offset(i as isize)).fin_time, 0);
            }

            TMPARAM_EVERY => {
                fin_time = TimestampTzPlusMilliseconds(
                    now,
                    (*timeouts.offset(i as isize)).delay_ms as int64,
                );
                enable_timeout(id, now, fin_time, (*timeouts.offset(i as isize)).delay_ms);
            }

            _ => {
                elog!(
                    ERROR,
                    "unrecognized timeout type %d",
                    (*timeouts.offset(i as isize)).type_ as c_int
                );
            }
        }
        i += 1;
    }

    /* Set the timer interrupt. */
    schedule_alarm(now);
}

/*
 * Cancel the specified timeout.
 *
 * The timeout's I've-been-fired indicator is reset,
 * unless keep_indicator is true.
 *
 * When a timeout is canceled, any other active timeout remains in force.
 * It's not an error to disable a timeout that is not enabled.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn disable_timeout(id: TimeoutId, keep_indicator: bool) {
    /* Assert request is sane */
    Assert!(all_timeouts_initialized);
    Assert!((*all_timeouts_at(id)).timeout_handler.is_some());

    /* Disable timeout interrupts for safety. */
    disable_alarm();

    /* Find the timeout and remove it from the active list. */
    if read_volatile(&raw const (*all_timeouts_at(id)).active) {
        remove_timeout_index(find_active_timeout(id));
    }

    /* Mark it inactive, whether it was active or not. */
    if !keep_indicator {
        write_volatile(&raw mut (*all_timeouts_at(id)).indicator, false);
    }

    /* Reschedule the interrupt, if any timeouts remain active. */
    if read_volatile(&raw const num_active_timeouts) > 0 {
        schedule_alarm(GetCurrentTimestamp());
    }
}

/*
 * Cancel multiple timeouts at once.
 *
 * The timeouts' I've-been-fired indicators are reset,
 * unless timeouts[i].keep_indicator is true.
 *
 * This works like calling disable_timeout() multiple times.
 * Use this to reduce the number of GetCurrentTimestamp()
 * and setitimer() calls needed to cancel multiple timeouts.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn disable_timeouts(timeouts: *const DisableTimeoutParams, count: c_int) {
    let mut i: c_int;

    Assert!(all_timeouts_initialized);

    /* Disable timeout interrupts for safety. */
    disable_alarm();

    /* Cancel the timeout(s). */
    i = 0;
    while i < count {
        let id: TimeoutId = (*timeouts.offset(i as isize)).id;

        Assert!((*all_timeouts_at(id)).timeout_handler.is_some());

        if read_volatile(&raw const (*all_timeouts_at(id)).active) {
            remove_timeout_index(find_active_timeout(id));
        }

        if !(*timeouts.offset(i as isize)).keep_indicator {
            write_volatile(&raw mut (*all_timeouts_at(id)).indicator, false);
        }
        i += 1;
    }

    /* Reschedule the interrupt, if any timeouts remain active. */
    if read_volatile(&raw const num_active_timeouts) > 0 {
        schedule_alarm(GetCurrentTimestamp());
    }
}

/*
 * Disable the signal handler, remove all timeouts from the active list,
 * and optionally reset their timeout indicators.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn disable_all_timeouts(keep_indicators: bool) {
    let mut i: c_int;

    disable_alarm();

    /*
     * We used to disable the timer interrupt here, but in common usage
     * patterns it's cheaper to leave it enabled; that may save us from having
     * to enable it again shortly.  See comments in schedule_alarm().
     */

    write_volatile(&raw mut num_active_timeouts, 0);

    i = 0;
    while i < MAX_TIMEOUTS as c_int {
        write_volatile(&raw mut (*all_timeouts_at(i as TimeoutId)).active, false);
        if !keep_indicators {
            write_volatile(&raw mut (*all_timeouts_at(i as TimeoutId)).indicator, false);
        }
        i += 1;
    }
}

/*
 * Return true if the timeout is active (enabled and not yet fired)
 *
 * This is, of course, subject to race conditions, as the timeout could fire
 * immediately after we look.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_timeout_active(id: TimeoutId) -> bool {
    read_volatile(&raw const (*all_timeouts_at(id)).active)
}

/*
 * Return the timeout's I've-been-fired indicator
 *
 * If reset_indicator is true, reset the indicator when returning true.
 * To avoid missing timeouts due to race conditions, we are careful not to
 * reset the indicator when returning false.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_timeout_indicator(id: TimeoutId, reset_indicator: bool) -> bool {
    if read_volatile(&raw const (*all_timeouts_at(id)).indicator) {
        if reset_indicator {
            write_volatile(&raw mut (*all_timeouts_at(id)).indicator, false);
        }
        return true;
    }
    false
}

/*
 * Return the time when the timeout was most recently activated
 *
 * Note: will return 0 if timeout has never been activated in this process.
 * However, we do *not* reset the start_time when a timeout occurs, so as
 * not to create a race condition if SIGALRM fires just as some code is
 * about to fetch the value.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_timeout_start_time(id: TimeoutId) -> TimestampTz {
    (*all_timeouts_at(id)).start_time
}

/*
 * Return the time when the timeout is, or most recently was, due to fire
 *
 * Note: will return 0 if timeout has never been activated in this process.
 * However, we do *not* reset the fin_time when a timeout occurs, so as
 * not to create a race condition if SIGALRM fires just as some code is
 * about to fetch the value.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_timeout_finish_time(id: TimeoutId) -> TimestampTz {
    (*all_timeouts_at(id)).fin_time
}
