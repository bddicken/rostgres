/*------------------------------------------------------------------------
 *
 * geqo_random.rs
 *	   random number generator
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/optimizer/geqo/geqo_random.rs
 *
 * Ported from geqo_random.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_double, c_int};

use pg_sys::*;

pg_check_decl!(geqo_set_seed(_, _));
pg_check_decl!(geqo_rand(_));
pg_check_decl!(geqo_randint(_, _, _));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn geqo_set_seed(root: *mut PlannerInfo, seed: c_double) {
    let private: *mut GeqoPrivateData = GetGeqoPrivateData(root);

    pg_prng_fseed(&raw mut (*private).random_state, seed);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn geqo_rand(root: *mut PlannerInfo) -> c_double {
    let private: *mut GeqoPrivateData = GetGeqoPrivateData(root);

    pg_prng_double(&raw mut (*private).random_state)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn geqo_randint(root: *mut PlannerInfo, upper: c_int, lower: c_int) -> c_int {
    let private: *mut GeqoPrivateData = GetGeqoPrivateData(root);

    /*
     * In current usage, "lower" is never negative so we can just use
     * pg_prng_uint64_range directly.
     */
    pg_prng_uint64_range(
        &raw mut (*private).random_state,
        lower as uint64,
        upper as uint64,
    ) as c_int
}
