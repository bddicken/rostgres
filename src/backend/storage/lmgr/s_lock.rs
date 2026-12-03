/*-------------------------------------------------------------------------
 *
 * s_lock.rs
 *	   Implementation of spinlocks.
 *
 * When waiting for a contended spinlock we loop tightly for awhile, then
 * delay using pg_usleep() and try again.  Preferably, "awhile" should be a
 * small multiple of the maximum time we expect a spinlock to be held.  100
 * iterations seems about right as an initial guess.  However, on a
 * uniprocessor the loop is a waste of cycles, while in a multi-CPU scenario
 * it's usually better to spin a bit longer than to call the kernel, so we try
 * to adapt the spin loop count depending on whether we seem to be in a
 * uniprocessor or multiprocessor.
 *
 * Note: you might think MIN_SPINS_PER_DELAY should be just 1, but you'd
 * be wrong; there are platforms where that can result in a "stuck
 * spinlock" failure.  This has been seen particularly on Alphas; it seems
 * that the first TAS after returning from kernel space will always fail
 * on that hardware.
 *
 * Once we do decide to block, we use randomly increasing pg_usleep()
 * delays. The first delay is 1 msec, then the delay randomly increases to
 * about one second, after which we reset to 1 msec and start again.  The
 * idea here is that in the presence of heavy contention we need to
 * increase the delay, else the spinlock holder may never get to run and
 * release the lock.  (Consider situation where spinlock holder has been
 * nice'd down in priority by the scheduler --- it will not get scheduled
 * until all would-be acquirers are sleeping, so if we always use a 1-msec
 * sleep, there is a real possibility of starvation.)  But we can't just
 * clamp the delay to an upper bound, else it would take a long time to
 * make a reasonable number of tries.
 *
 * We time out and declare error after NUM_DELAYS delays (thus, exactly
 * that many tries).  With the given settings, this will usually take 2 or
 * so minutes.  It seems better to fix the total number of tries (and thus
 * the probability of unintended failure) than to fix the total time
 * spent.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/storage/lmgr/s_lock.rs
 *
 * Ported from s_lock.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * Two kinds of code in the C are compiled by no build of the server, and
 * are kept here as comments, in place:
 *
 * - The code under `#if defined(S_LOCK_TEST)` (the my_wait_event_info
 *   variables, the fprintf()/exit() branch of s_lock_stuck(), the star
 *   printed by perform_spin_delay(), and the test program's main()).  The
 *   symbol is defined only by the old Makefile's `s_lock_test` target,
 *   which compiles s_lock.c itself into a standalone program linked with
 *   libpgcommon and libpgport; Meson has no such target, and a no_std
 *   library crate cannot be that program.
 * - s_unlock(), under `#ifdef USE_DEFAULT_S_UNLOCK`.  storage/s_lock.h
 *   defines that symbol only on a platform for which it has no S_UNLOCK()
 *   of its own; x86-64 and ARM, the only platforms the twins in
 *   pg_sys/include/storage/s_lock.rs carry (any other fails to compile
 *   there), both have one, so the C object never defines s_unlock() on
 *   them.
 */

use core::ffi::*;
use core::mem::MaybeUninit;

use pg_sys::*;

pg_check_decl!(s_lock(_, _, _, _));
pg_check_decl!(perform_spin_delay(_));
pg_check_decl!(finish_spin_delay(_));
pg_check_decl!(set_spins_per_delay(_));
pg_check_decl!(update_spins_per_delay(_));

/// `#define MIN_SPINS_PER_DELAY 10`
const MIN_SPINS_PER_DELAY: c_int = 10;
/// `#define MAX_SPINS_PER_DELAY 1000`
const MAX_SPINS_PER_DELAY: c_int = 1000;
/// `#define NUM_DELAYS 1000`
const NUM_DELAYS: c_int = 1000;
/// `#define MIN_DELAY_USEC 1000L`
const MIN_DELAY_USEC: c_long = 1000;
/// `#define MAX_DELAY_USEC 1000000L`
const MAX_DELAY_USEC: c_long = 1000000;

/*
 * #ifdef S_LOCK_TEST
 * /*
 *  * These are needed by pgstat_report_wait_start in the standalone compile of
 *  * s_lock_test.
 *  */
 * static uint32 local_my_wait_event_info;
 * uint32	   *my_wait_event_info = &local_my_wait_event_info;
 * #endif
 */

/* DEFAULT_SPINS_PER_DELAY is a bare int in storage/s_lock.h */
static mut spins_per_delay: c_int = DEFAULT_SPINS_PER_DELAY;

/*
 * s_lock_stuck() - complain about a stuck spinlock
 */
unsafe fn s_lock_stuck(file: *const c_char, line: c_int, mut func: *const c_char) {
    pg_func!(s_lock_stuck);

    if func.is_null() {
        func = c"(unknown)".as_ptr();
    }
    /*
     * #if defined(S_LOCK_TEST)
     * 	fprintf(stderr,
     * 			"\nStuck spinlock detected at %s, %s:%d.\n",
     * 			func, file, line);
     * 	exit(1);
     * #else
     */
    elog!(
        PANIC,
        "stuck spinlock detected at %s, %s:%d",
        func,
        file,
        line
    );
    /* #endif */
}

/*
 * s_lock(lock) - platform-independent portion of waiting for a spinlock.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn s_lock(
    lock: *mut slock_t,
    file: *const c_char,
    line: c_int,
    func: *const c_char,
) -> c_int {
    let mut delayStatus: MaybeUninit<SpinDelayStatus> = MaybeUninit::uninit();

    init_spin_delay(delayStatus.as_mut_ptr(), file, line, func);

    while TAS_SPIN(lock) != 0 {
        perform_spin_delay(delayStatus.as_mut_ptr());
    }

    finish_spin_delay(delayStatus.as_mut_ptr());

    (*delayStatus.as_ptr()).delays
}

/*
 * #ifdef USE_DEFAULT_S_UNLOCK
 * void
 * s_unlock(volatile slock_t *lock)
 * {
 * 	*lock = 0;
 * }
 * #endif
 */

/*
 * Wait while spinning on a contended spinlock.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn perform_spin_delay(status: *mut SpinDelayStatus) {
    /* CPU-specific delay each time through the loop */
    SPIN_DELAY();

    /* Block the process every spins_per_delay tries */
    (*status).spins = (*status).spins.wrapping_add(1);
    if (*status).spins >= spins_per_delay {
        (*status).delays = (*status).delays.wrapping_add(1);
        if (*status).delays > NUM_DELAYS {
            s_lock_stuck((*status).file, (*status).line, (*status).func);
        }

        if (*status).cur_delay == 0 {
            /* first time to delay? */
            (*status).cur_delay = MIN_DELAY_USEC as c_int;
        }

        /*
         * Once we start sleeping, the overhead of reporting a wait event is
         * justified. Actively spinning easily stands out in profilers, but
         * sleeping with an exponential backoff is harder to spot...
         *
         * We might want to report something more granular at some point, but
         * this is better than nothing.
         */
        pgstat_report_wait_start(WAIT_EVENT_SPIN_DELAY as uint32);
        pg_usleep((*status).cur_delay as c_long);
        pgstat_report_wait_end();

        /*
         * #if defined(S_LOCK_TEST)
         * 		fprintf(stdout, "*");
         * 		fflush(stdout);
         * #endif
         */

        /* increase delay by a random fraction between 1X and 2X */
        /*
         * cur_delay is at most MAX_DELAY_USEC here (it is reset to
         * MIN_DELAY_USEC whenever it exceeds that, below) and
         * pg_prng_double() is in [0, 1), so the double is below 1000000.5
         * and the (int) conversion is in range.
         */
        (*status).cur_delay = (*status).cur_delay.wrapping_add(
            ((*status).cur_delay as f64 * pg_prng_double(&raw mut pg_global_prng_state) + 0.5)
                as c_int,
        );
        /* wrap back to minimum delay when max is exceeded */
        if (*status).cur_delay as c_long > MAX_DELAY_USEC {
            (*status).cur_delay = MIN_DELAY_USEC as c_int;
        }

        (*status).spins = 0;
    }
}

/*
 * After acquiring a spinlock, update estimates about how long to loop.
 *
 * If we were able to acquire the lock without delaying, it's a good
 * indication we are in a multiprocessor.  If we had to delay, it's a sign
 * (but not a sure thing) that we are in a uniprocessor. Hence, we
 * decrement spins_per_delay slowly when we had to delay, and increase it
 * rapidly when we didn't.  It's expected that spins_per_delay will
 * converge to the minimum value on a uniprocessor and to the maximum
 * value on a multiprocessor.
 *
 * Note: spins_per_delay is local within our current process. We want to
 * average these observations across multiple backends, since it's
 * relatively rare for this function to even get entered, and so a single
 * backend might not live long enough to converge on a good value.  That
 * is handled by the two routines below.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn finish_spin_delay(status: *mut SpinDelayStatus) {
    if (*status).cur_delay == 0 {
        /* we never had to delay */
        if spins_per_delay < MAX_SPINS_PER_DELAY {
            /* spins_per_delay < 1000 here, so the + cannot overflow */
            spins_per_delay = Min(spins_per_delay + 100, MAX_SPINS_PER_DELAY);
        }
    } else {
        if spins_per_delay > MIN_SPINS_PER_DELAY {
            /* spins_per_delay > 10 here, so the - cannot overflow */
            spins_per_delay = Max(spins_per_delay - 1, MIN_SPINS_PER_DELAY);
        }
    }
}

/*
 * Set local copy of spins_per_delay during backend startup.
 *
 * NB: this has to be pretty fast as it is called while holding a spinlock
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn set_spins_per_delay(shared_spins_per_delay: c_int) {
    spins_per_delay = shared_spins_per_delay;
}

/*
 * Update shared estimate of spins_per_delay during backend exit.
 *
 * NB: this has to be pretty fast as it is called while holding a spinlock
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn update_spins_per_delay(shared_spins_per_delay: c_int) -> c_int {
    /*
     * We use an exponential moving average with a relatively slow adaption
     * rate, so that noise in any one backend's result won't affect the shared
     * value too much.  As long as both inputs are within the allowed range,
     * the result must be too, so we need not worry about clamping the result.
     *
     * We deliberately truncate rather than rounding; this is so that single
     * adjustments inside a backend can affect the shared estimate (see the
     * asymmetric adjustment rules above).
     */
    /* int arithmetic, wrapping as -fwrapv; int division truncates as in C */
    (shared_spins_per_delay
        .wrapping_mul(15)
        .wrapping_add(spins_per_delay))
        / 16
}

/*****************************************************************************/
/*
 * #if defined(S_LOCK_TEST)
 *
 * /*
 *  * test program for verifying a port's spinlock support.
 *  */
 *
 * struct test_lock_struct
 * {
 * 	char		pad1;
 * 	slock_t		lock;
 * 	char		pad2;
 * };
 *
 * volatile struct test_lock_struct test_lock;
 *
 * int
 * main()
 * {
 * 	pg_prng_seed(&pg_global_prng_state, (uint64) time(NULL));
 *
 * 	test_lock.pad1 = test_lock.pad2 = 0x44;
 *
 * 	S_INIT_LOCK(&test_lock.lock);
 *
 * 	if (test_lock.pad1 != 0x44 || test_lock.pad2 != 0x44)
 * 	{
 * 		printf("S_LOCK_TEST: failed, declared datatype is wrong size\n");
 * 		return 1;
 * 	}
 *
 * 	S_LOCK(&test_lock.lock);
 *
 * 	if (test_lock.pad1 != 0x44 || test_lock.pad2 != 0x44)
 * 	{
 * 		printf("S_LOCK_TEST: failed, declared datatype is wrong size\n");
 * 		return 1;
 * 	}
 *
 * 	S_UNLOCK(&test_lock.lock);
 *
 * 	if (test_lock.pad1 != 0x44 || test_lock.pad2 != 0x44)
 * 	{
 * 		printf("S_LOCK_TEST: failed, declared datatype is wrong size\n");
 * 		return 1;
 * 	}
 *
 * 	S_LOCK(&test_lock.lock);
 *
 * 	if (test_lock.pad1 != 0x44 || test_lock.pad2 != 0x44)
 * 	{
 * 		printf("S_LOCK_TEST: failed, declared datatype is wrong size\n");
 * 		return 1;
 * 	}
 *
 * 	printf("S_LOCK_TEST: this will print %d stars and then\n", NUM_DELAYS);
 * 	printf("             exit with a 'stuck spinlock' message\n");
 * 	printf("             if S_LOCK() and TAS() are working.\n");
 * 	fflush(stdout);
 *
 * 	s_lock(&test_lock.lock, __FILE__, __LINE__, __func__);
 *
 * 	printf("S_LOCK_TEST: failed, lock not locked\n");
 * 	return 1;
 * }
 *
 * #endif							/* S_LOCK_TEST */
 */
