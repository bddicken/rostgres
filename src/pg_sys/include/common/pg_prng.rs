//! Twins of the macros in src/include/common/pg_prng.h.

use core::mem::size_of;

use crate::*;

/// Initialize the PRNG state from the pg_strong_random source,
/// taking care that we don't produce all-zeroes.  If this returns false,
/// caller should initialize the PRNG state from some other random seed,
/// using pg_prng_[f]seed.
///
/// We implement this as a macro, so that the pg_strong_random() call is
/// in the caller.  If it were in pg_prng.c, programs using pg_prng.c
/// but not needing strong seeding would nonetheless be forced to pull in
/// pg_strong_random.c and thence OpenSSL.
///
/// ```c
/// #define pg_prng_strong_seed(state) \
///     (pg_strong_random(state, sizeof(pg_prng_state)) ? \
///      pg_prng_seed_check(state) : false)
/// ```
#[inline(always)]
pub unsafe fn pg_prng_strong_seed(state: *mut pg_prng_state) -> bool {
    if pg_strong_random(state.cast(), size_of::<pg_prng_state>()) {
        pg_prng_seed_check(state)
    } else {
        false
    }
}
