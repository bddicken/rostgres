/*-------------------------------------------------------------------------
 *
 * sampling.rs
 *	  Relation block sampling routines.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/misc/sampling.rs
 *
 * Ported from sampling.c.
 *
 * Port notes.
 *
 * Every floating-point expression keeps the C's order of operations; an int
 * operand is converted to double where the C converts it, and an int
 * literal added to a double (`t + 1`) is written as the double it becomes.
 * The int and BlockNumber arithmetic wraps, as the C's does.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_int;

use pg_sys::libc::{exp, floor, log};
use pg_sys::*;

pg_check_decl!(BlockSampler_Init(_, _, _, _));
pg_check_decl!(BlockSampler_HasMore(_));
pg_check_decl!(BlockSampler_Next(_));
pg_check_decl!(reservoir_init_selection_state(_, _));
pg_check_decl!(reservoir_get_next_S(_, _, _));
pg_check_decl!(sampler_random_init_state(_, _));
pg_check_decl!(sampler_random_fract(_));
pg_check_decl!(anl_random_fract());
pg_check_decl!(anl_init_selection_state(_));
pg_check_decl!(anl_get_next_S(_, _, _));

/*
 * BlockSampler_Init -- prepare for random sampling of blocknumbers
 *
 * BlockSampler provides algorithm for block level sampling of a relation
 * as discussed on pgsql-hackers 2004-04-02 (subject "Large DB")
 * It selects a random sample of samplesize blocks out of
 * the nblocks blocks in the table. If the table has less than
 * samplesize blocks, all blocks are selected.
 *
 * Since we know the total number of blocks in advance, we can use the
 * straightforward Algorithm S from Knuth 3.4.2, rather than Vitter's
 * algorithm.
 *
 * Returns the number of blocks that BlockSampler_Next will return.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BlockSampler_Init(
    bs: BlockSampler,
    nblocks: BlockNumber,
    samplesize: c_int,
    randseed: uint32,
) -> BlockNumber {
    (*bs).N = nblocks; /* measured table size */

    /*
     * If we decide to reduce samplesize for tables that have less or not much
     * more than samplesize blocks, here is the place to do it.
     */
    (*bs).n = samplesize;
    (*bs).t = 0; /* blocks scanned so far */
    (*bs).m = 0; /* blocks selected so far */

    sampler_random_init_state(randseed, &raw mut (*bs).randstate);

    /* the int n is converted to BlockNumber, as the comparison does */
    return Min((*bs).n as BlockNumber, (*bs).N);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn BlockSampler_HasMore(bs: BlockSampler) -> bool {
    return ((*bs).t < (*bs).N) && ((*bs).m < (*bs).n);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn BlockSampler_Next(bs: BlockSampler) -> BlockNumber {
    let mut K: BlockNumber = (*bs).N.wrapping_sub((*bs).t); /* remaining blocks */
    let k: c_int = (*bs).n.wrapping_sub((*bs).m); /* blocks still to sample */
    let mut p: f64; /* probability to skip block */
    let V: f64; /* random */

    Assert!(BlockSampler_HasMore(bs)); /* hence K > 0 and k > 0 */

    if k as BlockNumber >= K {
        /* need all the rest */
        (*bs).m = (*bs).m.wrapping_add(1);
        let t = (*bs).t;
        (*bs).t = t.wrapping_add(1);
        return t;
    }

    /*----------
     * It is not obvious that this code matches Knuth's Algorithm S.
     * Knuth says to skip the current block with probability 1 - k/K.
     * If we are to skip, we should advance t (hence decrease K), and
     * repeat the same probabilistic test for the next block.  The naive
     * implementation thus requires a sampler_random_fract() call for each
     * block number.  But we can reduce this to one sampler_random_fract()
     * call per selected block, by noting that each time the while-test
     * succeeds, we can reinterpret V as a uniform random number in the range
     * 0 to p. Therefore, instead of choosing a new V, we just adjust p to be
     * the appropriate fraction of its former value, and our next loop
     * makes the appropriate probabilistic test.
     *
     * We have initially K > k > 0.  If the loop reduces K to equal k,
     * the next while-test must fail since p will become exactly zero
     * (we assume there will not be roundoff error in the division).
     * (Note: Knuth suggests a "<=" loop condition, but we use "<" just
     * to be doubly sure about roundoff error.)  Therefore K cannot become
     * less than k, which means that we cannot fail to select enough blocks.
     *----------
     */
    V = sampler_random_fract(&raw mut (*bs).randstate);
    p = 1.0 - k as f64 / K as f64;
    while V < p {
        /* skip */
        (*bs).t = (*bs).t.wrapping_add(1);
        K = K.wrapping_sub(1); /* keep K == N - t */

        /* adjust p to be new cutoff point in reduced range */
        p *= 1.0 - k as f64 / K as f64;
    }

    /* select */
    (*bs).m = (*bs).m.wrapping_add(1);
    let t = (*bs).t;
    (*bs).t = t.wrapping_add(1);
    return t;
}

/*
 * These two routines embody Algorithm Z from "Random sampling with a
 * reservoir" by Jeffrey S. Vitter, in ACM Trans. Math. Softw. 11, 1
 * (Mar. 1985), Pages 37-57.  Vitter describes his algorithm in terms
 * of the count S of records to skip before processing another record.
 * It is computed primarily based on t, the number of records already read.
 * The only extra state needed between calls is W, a random state variable.
 *
 * reservoir_init_selection_state computes the initial W value.
 *
 * Given that we've already read t records (t >= n), reservoir_get_next_S
 * determines the number of records to skip before the next record is
 * processed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn reservoir_init_selection_state(rs: ReservoirState, n: c_int) {
    /*
     * Reservoir sampling is not used anywhere where it would need to return
     * repeatable results so we can initialize it randomly.
     */
    sampler_random_init_state(
        pg_prng_uint32(&raw mut pg_global_prng_state),
        &raw mut (*rs).randstate,
    );

    /* Initial value of W (for use when Algorithm Z is first applied) */
    (*rs).W = exp(-log(sampler_random_fract(&raw mut (*rs).randstate)) / n as f64);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn reservoir_get_next_S(rs: ReservoirState, mut t: f64, n: c_int) -> f64 {
    let mut S: f64;

    /* The magic constant here is T from Vitter's paper */
    if t <= (22.0 * n as f64) {
        /* Process records using Algorithm X until t is large enough */
        let V: f64;
        let mut quot: f64;

        V = sampler_random_fract(&raw mut (*rs).randstate); /* Generate V */
        S = 0.0;
        t += 1.0;
        /* Note: "num" in Vitter's code is always equal to t - n */
        quot = (t - n as f64) / t;
        /* Find min S satisfying (4.1) */
        while quot > V {
            S += 1.0;
            t += 1.0;
            quot *= (t - n as f64) / t;
        }
    } else {
        /* Now apply Algorithm Z */
        let mut W: f64 = (*rs).W;
        let term: f64 = t - n as f64 + 1.0;

        loop {
            let mut numer: f64;
            let numer_lim: f64;
            let mut denom: f64;
            let U: f64;
            let X: f64;
            let lhs: f64;
            let rhs: f64;
            let mut y: f64;
            let tmp: f64;

            /* Generate U and X */
            U = sampler_random_fract(&raw mut (*rs).randstate);
            X = t * (W - 1.0);
            S = floor(X); /* S is tentatively set to floor(X) */
            /* Test if U <= h(S)/cg(X) in the manner of (6.3) */
            tmp = (t + 1.0) / term;
            lhs = exp(log(((U * tmp * tmp) * (term + S)) / (t + X)) / n as f64);
            rhs = (((t + X) / (term + S)) * term) / t;
            if lhs <= rhs {
                W = rhs / lhs;
                break;
            }
            /* Test if U <= f(S)/cg(X) */
            y = (((U * (t + 1.0)) / term) * (t + S + 1.0)) / (t + X);
            if (n as f64) < S {
                denom = t;
                numer_lim = term + S;
            } else {
                denom = t - n as f64 + S;
                numer_lim = t + 1.0;
            }
            numer = t + S;
            while numer >= numer_lim {
                y *= numer / denom;
                denom -= 1.0;
                numer -= 1.0;
            }
            W = exp(-log(sampler_random_fract(&raw mut (*rs).randstate)) / n as f64); /* Generate W in advance */
            if exp(log(y) / n as f64) <= (t + X) / t {
                break;
            }
        }
        (*rs).W = W;
    }
    return S;
}

/*----------
 * Random number generator used by sampling
 *----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sampler_random_init_state(seed: uint32, randstate: *mut pg_prng_state) {
    pg_prng_seed(randstate, seed as uint64);
}

/* Select a random value R uniformly distributed in (0 - 1) */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sampler_random_fract(randstate: *mut pg_prng_state) -> f64 {
    let mut res: f64;

    /* pg_prng_double returns a value in [0.0 - 1.0), so we must reject 0.0 */
    loop {
        res = pg_prng_double(randstate);
        if !unlikely(res == 0.0) {
            break;
        }
    }
    return res;
}

/*
 * Backwards-compatible API for block sampling
 *
 * This code is now deprecated, but since it's still in use by many FDWs,
 * we should keep it for awhile at least.  The functionality is the same as
 * sampler_random_fract/reservoir_init_selection_state/reservoir_get_next_S,
 * except that a common random state is used across all callers.
 */
static mut oldrs: ReservoirStateData = ReservoirStateData {
    W: 0.0,
    randstate: pg_prng_state { s0: 0, s1: 0 },
};
static mut oldrs_initialized: bool = false;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn anl_random_fract() -> f64 {
    /* initialize if first time through */
    if unlikely(!oldrs_initialized) {
        sampler_random_init_state(
            pg_prng_uint32(&raw mut pg_global_prng_state),
            &raw mut oldrs.randstate,
        );
        oldrs_initialized = true;
    }

    /* and compute a random fraction */
    return sampler_random_fract(&raw mut oldrs.randstate);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn anl_init_selection_state(n: c_int) -> f64 {
    /* initialize if first time through */
    if unlikely(!oldrs_initialized) {
        sampler_random_init_state(
            pg_prng_uint32(&raw mut pg_global_prng_state),
            &raw mut oldrs.randstate,
        );
        oldrs_initialized = true;
    }

    /* Initial value of W (for use when Algorithm Z is first applied) */
    return exp(-log(sampler_random_fract(&raw mut oldrs.randstate)) / n as f64);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn anl_get_next_S(t: f64, n: c_int, stateptr: *mut f64) -> f64 {
    let result: f64;

    oldrs.W = *stateptr;
    result = reservoir_get_next_S(&raw mut oldrs, t, n);
    *stateptr = oldrs.W;
    return result;
}
