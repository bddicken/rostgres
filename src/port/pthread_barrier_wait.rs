/*-------------------------------------------------------------------------
 *
 * pthread_barrier_wait.rs
 *    Implementation of pthread_barrier_t support for platforms lacking it.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *    src/port/pthread_barrier_wait.rs
 *
 * Ported from pthread_barrier_wait.c.  The C file stays in the tree for the
 * frontend programs that compile it (port/DECISIONS.md, 3); the server
 * links this port.
 *
 * Meson compiles the C only where the C library has no
 * pthread_barrier_wait() (!HAVE_PTHREAD_BARRIER_WAIT: macOS here, not
 * glibc); crate.rs declares this module under the same cfg.
 * pthread_barrier_t is port/pg_pthread.h's struct pg_pthread_barrier.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_void};
use core::ptr::null;

use pg_sys::*;

pg_check_decl!(pthread_barrier_init(_, _, _));
pg_check_decl!(pthread_barrier_wait(_));
pg_check_decl!(pthread_barrier_destroy(_));

/* #include "port/pg_pthread.h" */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_barrier_init(
    barrier: *mut pthread_barrier_t,
    attr: *const c_void,
    count: c_int,
) -> c_int {
    let mut error: c_int;
    let _ = attr;

    (*barrier).sense = false;
    (*barrier).count = count;
    (*barrier).arrived = 0;
    error = pthread_cond_init(&raw mut (*barrier).cond, null());
    if error != 0 {
        return error;
    }
    error = pthread_mutex_init(&raw mut (*barrier).mutex, null());
    if error != 0 {
        pthread_cond_destroy(&raw mut (*barrier).cond);
        return error;
    }

    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_barrier_wait(barrier: *mut pthread_barrier_t) -> c_int {
    let initial_sense: bool;

    pthread_mutex_lock(&raw mut (*barrier).mutex);

    /* We have arrived at the barrier. */
    (*barrier).arrived = (*barrier).arrived.wrapping_add(1);
    Assert!((*barrier).arrived <= (*barrier).count);

    /* If we were the last to arrive, release the others and return. */
    if (*barrier).arrived == (*barrier).count {
        (*barrier).arrived = 0;
        (*barrier).sense = !(*barrier).sense;
        pthread_mutex_unlock(&raw mut (*barrier).mutex);
        pthread_cond_broadcast(&raw mut (*barrier).cond);

        return PTHREAD_BARRIER_SERIAL_THREAD;
    }

    /* Wait for someone else to flip the sense. */
    initial_sense = (*barrier).sense;
    loop {
        pthread_cond_wait(&raw mut (*barrier).cond, &raw mut (*barrier).mutex);
        if (*barrier).sense != initial_sense {
            break;
        }
    }

    pthread_mutex_unlock(&raw mut (*barrier).mutex);

    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_barrier_destroy(barrier: *mut pthread_barrier_t) -> c_int {
    pthread_cond_destroy(&raw mut (*barrier).cond);
    pthread_mutex_destroy(&raw mut (*barrier).mutex);
    0
}
