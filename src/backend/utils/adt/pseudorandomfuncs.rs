/*-------------------------------------------------------------------------
 *
 * pseudorandomfuncs.rs
 *	  Functions giving SQL access to a pseudorandom number generator.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/pseudorandomfuncs.rs
 *
 * Ported from pseudorandomfuncs.c.
 *
 *-------------------------------------------------------------------------
 */

use pg_sys::libc::isnan;
use pg_sys::*;

pg_check_decl!(setseed(_));
pg_check_decl!(drandom(_));
pg_check_decl!(drandom_normal(_));
pg_check_decl!(int4random(_));
pg_check_decl!(int8random(_));
pg_check_decl!(numeric_random(_));
pg_check_decl!(date_random(_));
pg_check_decl!(timestamp_random(_));
pg_check_decl!(timestamptz_random(_));

/* Shared PRNG state used by all the random functions */
static mut prng_state: pg_prng_state = pg_prng_state { s0: 0, s1: 0 };
static mut prng_seed_set: bool = false;

/*
 * Macro for checking the range bounds of random(min, max) functions. Throws
 * an error if they're the wrong way round.
 *
 * A macro here too: the error is reported under the name of the function
 * that uses it, which must have a pg_func!() line.
 */
macro_rules! CHECK_RANGE_BOUNDS {
    ($rmin:expr, $rmax:expr) => {
        if ($rmin) > ($rmax) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("lower bound must be less than or equal to upper bound")
            );
        }
    };
}

/*
 * initialize_prng() -
 *
 *	Initialize (seed) the PRNG, if not done yet in this process.
 */
unsafe fn initialize_prng() {
    if unlikely(!prng_seed_set) {
        /*
         * If possible, seed the PRNG using high-quality random bits. Should
         * that fail for some reason, we fall back on a lower-quality seed
         * based on current time and PID.
         */
        if unlikely(!pg_prng_strong_seed(&raw mut prng_state)) {
            let now: TimestampTz = GetCurrentTimestamp();
            let iseed: uint64;

            /* Mix the PID with the most predictable bits of the timestamp */
            iseed = now as uint64 ^ ((MyProcPid as uint64) << 32);
            pg_prng_seed(&raw mut prng_state, iseed);
        }
        prng_seed_set = true;
    }
}

/*
 * setseed() -
 *
 *	Seed the PRNG from a specified value in the range [-1.0, 1.0].
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn setseed(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(setseed);
    let seed: float8 = PG_GETARG_FLOAT8(fcinfo, 0);

    if seed < -1 as float8 || seed > 1 as float8 || isnan(seed) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("setseed parameter %g is out of allowed range [-1,1]", seed)
        );
    }

    pg_prng_fseed(&raw mut prng_state, seed);
    prng_seed_set = true;

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * drandom() -
 *
 *	Returns a random number chosen uniformly in the range [0.0, 1.0).
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn drandom(fcinfo: FunctionCallInfo) -> Datum {
    let result: float8;

    initialize_prng();

    /* pg_prng_double produces desired result range [0.0, 1.0) */
    result = pg_prng_double(&raw mut prng_state);

    Float8GetDatum(result)
}

/*
 * drandom_normal() -
 *
 *	Returns a random number from a normal distribution.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn drandom_normal(fcinfo: FunctionCallInfo) -> Datum {
    let mean: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let stddev: float8 = PG_GETARG_FLOAT8(fcinfo, 1);
    let result: float8;
    let z: float8;

    initialize_prng();

    /* Get random value from standard normal(mean = 0.0, stddev = 1.0) */
    z = pg_prng_double_normal(&raw mut prng_state);
    /* Transform the normal standard variable (z) */
    /* using the target normal distribution parameters */
    /*
     * The C is built with -ffp-contract=off, so this multiply and add are not
     * fused into one operation there either.
     */
    result = (stddev * z) + mean;

    Float8GetDatum(result)
}

/*
 * int4random() -
 *
 *	Returns a random 32-bit integer chosen uniformly in the specified range.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4random(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int4random);
    let rmin: int32 = PG_GETARG_INT32(fcinfo, 0);
    let rmax: int32 = PG_GETARG_INT32(fcinfo, 1);
    let result: int32;

    CHECK_RANGE_BOUNDS!(rmin, rmax);

    initialize_prng();

    result = pg_prng_int64_range(&raw mut prng_state, rmin as int64, rmax as int64) as int32;

    Int32GetDatum(result)
}

/*
 * int8random() -
 *
 *	Returns a random 64-bit integer chosen uniformly in the specified range.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8random(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int8random);
    let rmin: int64 = PG_GETARG_INT64(fcinfo, 0);
    let rmax: int64 = PG_GETARG_INT64(fcinfo, 1);
    let result: int64;

    CHECK_RANGE_BOUNDS!(rmin, rmax);

    initialize_prng();

    result = pg_prng_int64_range(&raw mut prng_state, rmin, rmax);

    Int64GetDatum(result)
}

/*
 * numeric_random() -
 *
 *	Returns a random numeric value chosen uniformly in the specified range.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_random(fcinfo: FunctionCallInfo) -> Datum {
    let rmin: Numeric = PG_GETARG_NUMERIC(fcinfo, 0);
    let rmax: Numeric = PG_GETARG_NUMERIC(fcinfo, 1);
    let result: Numeric;

    /* Leave range bound checking to random_numeric() */

    initialize_prng();

    result = random_numeric(&raw mut prng_state, rmin, rmax);

    NumericGetDatum(result)
}

/*
 * date_random() -
 *
 *	Returns a random date chosen uniformly in the specified range.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn date_random(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(date_random);
    let rmin: int32 = PG_GETARG_DATEADT(fcinfo, 0) as int32;
    let rmax: int32 = PG_GETARG_DATEADT(fcinfo, 1) as int32;
    let result: DateADT;

    CHECK_RANGE_BOUNDS!(rmin, rmax);

    if DATE_IS_NOBEGIN(rmin) || DATE_IS_NOEND(rmax) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("lower and upper bounds must be finite")
        );
    }

    initialize_prng();

    result = pg_prng_int64_range(&raw mut prng_state, rmin as int64, rmax as int64) as DateADT;

    DateADTGetDatum(result)
}

/*
 * timestamp_random() -
 *
 *	Returns a random timestamp chosen uniformly in the specified range.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamp_random(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timestamp_random);
    let rmin: int64 = PG_GETARG_TIMESTAMP(fcinfo, 0) as int64;
    let rmax: int64 = PG_GETARG_TIMESTAMP(fcinfo, 1) as int64;
    let result: Timestamp;

    CHECK_RANGE_BOUNDS!(rmin, rmax);

    if TIMESTAMP_IS_NOBEGIN(rmin) || TIMESTAMP_IS_NOEND(rmax) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("lower and upper bounds must be finite")
        );
    }

    initialize_prng();

    result = pg_prng_int64_range(&raw mut prng_state, rmin, rmax) as Timestamp;

    TimestampGetDatum(result)
}

/*
 * timestamptz_random() -
 *
 *	Returns a random timestamptz chosen uniformly in the specified range.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timestamptz_random(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(timestamptz_random);
    let rmin: int64 = PG_GETARG_TIMESTAMPTZ(fcinfo, 0) as int64;
    let rmax: int64 = PG_GETARG_TIMESTAMPTZ(fcinfo, 1) as int64;
    let result: TimestampTz;

    CHECK_RANGE_BOUNDS!(rmin, rmax);

    if TIMESTAMP_IS_NOBEGIN(rmin) || TIMESTAMP_IS_NOEND(rmax) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("lower and upper bounds must be finite")
        );
    }

    initialize_prng();

    result = pg_prng_int64_range(&raw mut prng_state, rmin, rmax) as TimestampTz;

    TimestampTzGetDatum(result)
}
