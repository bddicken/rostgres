/*-------------------------------------------------------------------------
 *
 * Pseudo-Random Number Generator
 *
 * We use Blackman and Vigna's xoroshiro128** 1.0 algorithm
 * to have a small, fast PRNG suitable for generating reasonably
 * good-quality 64-bit data.  This should not be considered
 * cryptographically strong, however.
 *
 * About these generators: https://prng.di.unimi.it/
 * See also https://en.wikipedia.org/wiki/List_of_random_number_generators
 *
 * Copyright (c) 2021-2026, PostgreSQL Global Development Group
 *
 * src/common/pg_prng.rs
 *
 * Ported from pg_prng.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_int;

use pg_sys::cconv::double_to_int64_as_c;
use pg_sys::libc::{M_PI, ldexp, log, sin, sqrt};
use pg_sys::*;

pg_check_decl!(pg_prng_seed(_, _));
pg_check_decl!(pg_prng_fseed(_, _));
pg_check_decl!(pg_prng_seed_check(_));
pg_check_decl!(pg_prng_uint64(_));
pg_check_decl!(pg_prng_uint64_range(_, _, _));
pg_check_decl!(pg_prng_int64(_));
pg_check_decl!(pg_prng_int64p(_));
pg_check_decl!(pg_prng_int64_range(_, _, _));
pg_check_decl!(pg_prng_uint32(_));
pg_check_decl!(pg_prng_int32(_));
pg_check_decl!(pg_prng_int32p(_));
pg_check_decl!(pg_prng_double(_));
pg_check_decl!(pg_prng_double_normal(_));
pg_check_decl!(pg_prng_bool(_));

/* X/Open (XSI) requires <math.h> to provide M_PI, but core POSIX does not */
/*
 * #ifndef M_PI
 * #define M_PI 3.14159265358979323846
 * #endif
 *
 * pg_sys::libc::M_PI, which is that value as a double on every platform.
 */

/* process-wide state vector */
/* no initializer in the C: zero */
#[unsafe(no_mangle)]
pub static mut pg_global_prng_state: pg_prng_state = pg_prng_state { s0: 0, s1: 0 };

/* the definition has the type common/pg_prng.h declares */
const _: () = {
    #[allow(dead_code)]
    unsafe fn check() {
        let _: [*mut pg_prng_state; 2] = [
            &raw mut pg_sys::pg_global_prng_state,
            &raw mut pg_global_prng_state,
        ];
    }
};

/*
 * 64-bit rotate left
 */
/* bits is 7, 24 or 37 at every call */
#[inline(always)]
#[allow(clippy::manual_rotate)] /* the C's two shifts */
fn rotl(x: uint64, bits: c_int) -> uint64 {
    (x << bits) | (x >> (64 - bits))
}

/*
 * The basic xoroshiro128** algorithm.
 * Generates and returns a 64-bit uniformly distributed number,
 * updating the state vector for next time.
 *
 * Note: the state vector must not be all-zeroes, as that is a fixed point.
 */
unsafe fn xoroshiro128ss(state: *mut pg_prng_state) -> uint64 {
    let s0: uint64 = (*state).s0;
    let sx: uint64 = (*state).s1 ^ s0;
    let val: uint64 = rotl(s0.wrapping_mul(5), 7).wrapping_mul(9);

    /* update state */
    (*state).s0 = rotl(s0, 24) ^ sx ^ (sx << 16);
    (*state).s1 = rotl(sx, 37);

    val
}

/*
 * We use this generator just to fill the xoroshiro128** state vector
 * from a 64-bit seed.
 */
#[allow(clippy::mixed_case_hex_literals)] /* the C's 0x9E3779B97f4A7C15 */
unsafe fn splitmix64(state: *mut uint64) -> uint64 {
    /* state update */
    *state = (*state).wrapping_add(0x9E3779B97f4A7C15);
    let mut val: uint64 = *state;

    /* value extraction */
    val = (val ^ (val >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    val = (val ^ (val >> 27)).wrapping_mul(0x94D049BB133111EB);

    val ^ (val >> 31)
}

/*
 * Initialize the PRNG state from a 64-bit integer,
 * taking care that we don't produce all-zeroes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_prng_seed(state: *mut pg_prng_state, mut seed: uint64) {
    (*state).s0 = splitmix64(&raw mut seed);
    (*state).s1 = splitmix64(&raw mut seed);
    /* Let's just make sure we didn't get all-zeroes */
    pg_prng_seed_check(state);
}

/*
 * Initialize the PRNG state from a double in the range [-1.0, 1.0],
 * taking care that we don't produce all-zeroes.
 */
/*
 * The server's callers (setseed(), which rejects anything outside
 * [-1.0, 1.0] and NaN, and geqo_seed, a setting between 0 and 1) keep the
 * product in range; for any other argument the conversion is the compiled
 * C's (double_to_int64_as_c).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_prng_fseed(state: *mut pg_prng_state, fseed: f64) {
    /* Assume there's about 52 mantissa bits; the sign contributes too. */
    let seed: int64 = double_to_int64_as_c((((1 as uint64) << 52) - 1) as f64 * fseed);

    pg_prng_seed(state, seed as uint64);
}

/*
 * Validate a PRNG seed value.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_prng_seed_check(state: *mut pg_prng_state) -> bool {
    /*
     * If the seeding mechanism chanced to produce all-zeroes, insert
     * something nonzero.  Anything would do; use Knuth's LCG parameters.
     */
    if unlikely((*state).s0 == 0 && (*state).s1 == 0) {
        (*state).s0 = 0x5851F42D4C957F2D;
        (*state).s1 = 0x14057B7EF767814F;
    }

    /* As a convenience for the pg_prng_strong_seed macro, return true */
    true
}

/*
 * Select a random uint64 uniformly from the range [0, PG_UINT64_MAX].
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_prng_uint64(state: *mut pg_prng_state) -> uint64 {
    xoroshiro128ss(state)
}

/*
 * Select a random uint64 uniformly from the range [rmin, rmax].
 * If the range is empty, rmin is always produced.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_prng_uint64_range(
    state: *mut pg_prng_state,
    rmin: uint64,
    rmax: uint64,
) -> uint64 {
    let mut val: uint64;

    if likely(rmax > rmin) {
        /*
         * Use bitmask rejection method to generate an offset in 0..range.
         * Each generated val is less than twice "range", so on average we
         * should not have to iterate more than twice.
         */
        let range: uint64 = rmax - rmin;
        /* range > 0, so the int is 0 to 63 */
        let rshift: uint32 = (63 - pg_leftmost_one_pos64(range)) as uint32;

        /* do { ... } while (val > range); */
        loop {
            val = xoroshiro128ss(state) >> rshift;
            if !(val > range) {
                break;
            }
        }
    } else {
        val = 0;
    }

    /* val <= rmax - rmin */
    rmin.wrapping_add(val)
}

/*
 * Select a random int64 uniformly from the range [PG_INT64_MIN, PG_INT64_MAX].
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_prng_int64(state: *mut pg_prng_state) -> int64 {
    xoroshiro128ss(state) as int64
}

/*
 * Select a random int64 uniformly from the range [0, PG_INT64_MAX].
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_prng_int64p(state: *mut pg_prng_state) -> int64 {
    (xoroshiro128ss(state) & 0x7FFFFFFFFFFFFFFF) as int64
}

/*
 * Select a random int64 uniformly from the range [rmin, rmax].
 * If the range is empty, rmin is always produced.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_prng_int64_range(
    state: *mut pg_prng_state,
    rmin: int64,
    rmax: int64,
) -> int64 {
    let val: int64;

    if likely(rmax > rmin) {
        let uval: uint64;

        /*
         * Use pg_prng_uint64_range().  Can't simply pass it rmin and rmax,
         * since (uint64) rmin will be larger than (uint64) rmax if rmin < 0.
         */
        uval = (rmin as uint64).wrapping_add(pg_prng_uint64_range(
            state,
            0,
            (rmax as uint64).wrapping_sub(rmin as uint64),
        ));

        /*
         * Safely convert back to int64, avoiding implementation-defined
         * behavior for values larger than PG_INT64_MAX.  Modern compilers
         * will reduce this to a simple assignment.
         */
        /*
         * uval - PG_INT64_MIN converts the int64 to uint64 (the usual
         * arithmetic conversions); the int64 sum cannot overflow, the
         * difference being below 2^63.
         */
        if uval > PG_INT64_MAX as uint64 {
            val = (uval.wrapping_sub(PG_INT64_MIN as uint64) as int64).wrapping_add(PG_INT64_MIN);
        } else {
            val = uval as int64;
        }
    } else {
        val = rmin;
    }

    val
}

/*
 * Select a random uint32 uniformly from the range [0, PG_UINT32_MAX].
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_prng_uint32(state: *mut pg_prng_state) -> uint32 {
    /*
     * Although xoroshiro128** is not known to have any weaknesses in
     * randomness of low-order bits, we prefer to use the upper bits of its
     * result here and below.
     */
    let v: uint64 = xoroshiro128ss(state);

    (v >> 32) as uint32
}

/*
 * Select a random int32 uniformly from the range [PG_INT32_MIN, PG_INT32_MAX].
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_prng_int32(state: *mut pg_prng_state) -> int32 {
    let v: uint64 = xoroshiro128ss(state);

    (v >> 32) as int32
}

/*
 * Select a random int32 uniformly from the range [0, PG_INT32_MAX].
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_prng_int32p(state: *mut pg_prng_state) -> int32 {
    let v: uint64 = xoroshiro128ss(state);

    (v >> 33) as int32
}

/*
 * Select a random double uniformly from the range [0.0, 1.0).
 *
 * Note: if you want a result in the range (0.0, 1.0], the standard way
 * to get that is "1.0 - pg_prng_double(state)".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_prng_double(state: *mut pg_prng_state) -> f64 {
    let v: uint64 = xoroshiro128ss(state);

    /*
     * As above, assume there's 52 mantissa bits in a double.  This result
     * could round to 1.0 if double's precision is less than that; but we
     * assume IEEE float arithmetic elsewhere in Postgres, so this seems OK.
     */
    ldexp((v >> (64 - 52)) as f64, -52)
}

/*
 * Select a random double from the normal distribution with
 * mean = 0.0 and stddev = 1.0.
 *
 * To get a result from a different normal distribution use
 *   STDDEV * pg_prng_double_normal() + MEAN
 *
 * Uses https://en.wikipedia.org/wiki/Box%E2%80%93Muller_transform
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_prng_double_normal(state: *mut pg_prng_state) -> f64 {
    let u1: f64;
    let u2: f64;
    let z0: f64;

    /*
     * pg_prng_double generates [0, 1), but for the basic version of the
     * Box-Muller transform the two uniformly distributed random numbers are
     * expected to be in (0, 1]; in particular we'd better not compute log(0).
     */
    u1 = 1.0 - pg_prng_double(state);
    u2 = 1.0 - pg_prng_double(state);

    /* Apply Box-Muller transform to get one normal-valued output */
    z0 = sqrt(-2.0 * log(u1)) * sin(2.0 * M_PI * u2);
    z0
}

/*
 * Select a random boolean value.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_prng_bool(state: *mut pg_prng_state) -> bool {
    let v: uint64 = xoroshiro128ss(state);

    (v >> 63) != 0
}
