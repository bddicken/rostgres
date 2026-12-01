/*-------------------------------------------------------------------------
 *
 * float.rs
 *	  Functions for the built-in floating-point types.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/float.rs
 *
 * Ported from float.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_double, c_float, c_int, c_uchar};
use core::mem::MaybeUninit;
use core::ptr::{null_mut, read_volatile, write_volatile};

use pg_sys::libc::{
    DBL_DIG, EDOM, ERANGE, FLT_DIG, HUGE_VAL, HUGE_VALF, M_PI, acos, acosh, asin, asinh, atan,
    atan2, atanh, cbrt, ceil, cos, cosh, erf, erfc, errno, exp, fabs, fabsf, floor, fmod, frexp,
    isinf, isnan, isspace, ldexp, lgamma, log, log10, pow, rint, sin, sinh, sqrt, strtod, strtof,
    tan, tanh, tgamma,
};
use pg_sys::*;

pg_check_decl!(float_overflow_error());
pg_check_decl!(float_underflow_error());
pg_check_decl!(float_zero_divide_error());
pg_check_decl!(float_overflow_error_ext(_));
pg_check_decl!(float_underflow_error_ext(_));
pg_check_decl!(float_zero_divide_error_ext(_));
pg_check_decl!(is_infinite(_));
pg_check_decl!(float4in(_));
pg_check_decl!(float4in_internal(_, _, _, _, _));
pg_check_decl!(float4out(_));
pg_check_decl!(float4recv(_));
pg_check_decl!(float4send(_));
pg_check_decl!(float8in(_));
pg_check_decl!(float8in_internal(_, _, _, _, _));
pg_check_decl!(float8out(_));
pg_check_decl!(float8out_internal(_));
pg_check_decl!(float8recv(_));
pg_check_decl!(float8send(_));
pg_check_decl!(float4abs(_));
pg_check_decl!(float4um(_));
pg_check_decl!(float4up(_));
pg_check_decl!(float4larger(_));
pg_check_decl!(float4smaller(_));
pg_check_decl!(float8abs(_));
pg_check_decl!(float8um(_));
pg_check_decl!(float8up(_));
pg_check_decl!(float8larger(_));
pg_check_decl!(float8smaller(_));
pg_check_decl!(float4pl(_));
pg_check_decl!(float4mi(_));
pg_check_decl!(float4mul(_));
pg_check_decl!(float4div(_));
pg_check_decl!(float8pl(_));
pg_check_decl!(float8mi(_));
pg_check_decl!(float8mul(_));
pg_check_decl!(float8div(_));
pg_check_decl!(float4_cmp_internal(_, _));
pg_check_decl!(float4eq(_));
pg_check_decl!(float4ne(_));
pg_check_decl!(float4lt(_));
pg_check_decl!(float4le(_));
pg_check_decl!(float4gt(_));
pg_check_decl!(float4ge(_));
pg_check_decl!(btfloat4cmp(_));
pg_check_decl!(btfloat4sortsupport(_));
pg_check_decl!(float8_cmp_internal(_, _));
pg_check_decl!(float8eq(_));
pg_check_decl!(float8ne(_));
pg_check_decl!(float8lt(_));
pg_check_decl!(float8le(_));
pg_check_decl!(float8gt(_));
pg_check_decl!(float8ge(_));
pg_check_decl!(btfloat8cmp(_));
pg_check_decl!(btfloat8sortsupport(_));
pg_check_decl!(btfloat48cmp(_));
pg_check_decl!(btfloat84cmp(_));
pg_check_decl!(in_range_float8_float8(_));
pg_check_decl!(in_range_float4_float8(_));
pg_check_decl!(ftod(_));
pg_check_decl!(dtof(_));
pg_check_decl!(dtoi4(_));
pg_check_decl!(dtoi2(_));
pg_check_decl!(i4tod(_));
pg_check_decl!(i2tod(_));
pg_check_decl!(ftoi4(_));
pg_check_decl!(ftoi2(_));
pg_check_decl!(i4tof(_));
pg_check_decl!(i2tof(_));
pg_check_decl!(dround(_));
pg_check_decl!(dceil(_));
pg_check_decl!(dfloor(_));
pg_check_decl!(dsign(_));
pg_check_decl!(dtrunc(_));
pg_check_decl!(dsqrt(_));
pg_check_decl!(dcbrt(_));
pg_check_decl!(dpow(_));
pg_check_decl!(dexp(_));
pg_check_decl!(dlog1(_));
pg_check_decl!(dlog10(_));
pg_check_decl!(dacos(_));
pg_check_decl!(dasin(_));
pg_check_decl!(datan(_));
pg_check_decl!(datan2(_));
pg_check_decl!(dcos(_));
pg_check_decl!(dcot(_));
pg_check_decl!(dsin(_));
pg_check_decl!(dtan(_));
pg_check_decl!(dacosd(_));
pg_check_decl!(dasind(_));
pg_check_decl!(datand(_));
pg_check_decl!(datan2d(_));
pg_check_decl!(dcosd(_));
pg_check_decl!(dcotd(_));
pg_check_decl!(dsind(_));
pg_check_decl!(dtand(_));
pg_check_decl!(degrees(_));
pg_check_decl!(dpi(_));
pg_check_decl!(radians(_));
pg_check_decl!(dsinh(_));
pg_check_decl!(dcosh(_));
pg_check_decl!(dtanh(_));
pg_check_decl!(dasinh(_));
pg_check_decl!(dacosh(_));
pg_check_decl!(datanh(_));
pg_check_decl!(derf(_));
pg_check_decl!(derfc(_));
pg_check_decl!(dgamma(_));
pg_check_decl!(dlgamma(_));
pg_check_decl!(float8_combine(_));
pg_check_decl!(float8_accum(_));
pg_check_decl!(float4_accum(_));
pg_check_decl!(float8_avg(_));
pg_check_decl!(float8_var_pop(_));
pg_check_decl!(float8_var_samp(_));
pg_check_decl!(float8_stddev_pop(_));
pg_check_decl!(float8_stddev_samp(_));
pg_check_decl!(float8_regr_accum(_));
pg_check_decl!(float8_regr_combine(_));
pg_check_decl!(float8_regr_sxx(_));
pg_check_decl!(float8_regr_syy(_));
pg_check_decl!(float8_regr_sxy(_));
pg_check_decl!(float8_regr_avgx(_));
pg_check_decl!(float8_regr_avgy(_));
pg_check_decl!(float8_covar_pop(_));
pg_check_decl!(float8_covar_samp(_));
pg_check_decl!(float8_corr(_));
pg_check_decl!(float8_regr_r2(_));
pg_check_decl!(float8_regr_slope(_));
pg_check_decl!(float8_regr_intercept(_));
pg_check_decl!(float48pl(_));
pg_check_decl!(float48mi(_));
pg_check_decl!(float48mul(_));
pg_check_decl!(float48div(_));
pg_check_decl!(float84pl(_));
pg_check_decl!(float84mi(_));
pg_check_decl!(float84mul(_));
pg_check_decl!(float84div(_));
pg_check_decl!(float48eq(_));
pg_check_decl!(float48ne(_));
pg_check_decl!(float48lt(_));
pg_check_decl!(float48le(_));
pg_check_decl!(float48gt(_));
pg_check_decl!(float48ge(_));
pg_check_decl!(float84eq(_));
pg_check_decl!(float84ne(_));
pg_check_decl!(float84lt(_));
pg_check_decl!(float84le(_));
pg_check_decl!(float84gt(_));
pg_check_decl!(float84ge(_));
pg_check_decl!(width_bucket_float8(_));

/*
 * Reject building with gcc's -ffast-math switch.  It breaks our handling of
 * float Infinity and NaN values (via -ffinite-math-only), causes results to
 * be less accurate than expected (via -funsafe-math-optimizations and
 * -fexcess-precision=fast), and causes some math error reports to be missed
 * (via -fno-math-errno).  Unfortunately we can't easily detect cases where
 * those options were given individually, but this at least catches the most
 * obvious case.
 *
 * We test this only here, not in any header file, to allow extensions to use
 * -ffast-math if they need to.  But the inline functions in float.h will
 * misbehave in such an extension, so its authors had better be careful.
 */
/*
 * #ifdef __FAST_MATH__ / #error: Rust has no switch that relaxes IEEE
 * semantics for ordinary float arithmetic, so there is nothing to reject.
 */

/*
 * Configurable GUC parameter
 *
 * If >0, use shortest-decimal format for output; this is both the default and
 * allows for compatibility with clients that explicitly set a value here to
 * get round-trip-accurate results. If 0 or less, then use the old, slow,
 * decimal rounding method.
 */
#[unsafe(no_mangle)]
pub static mut extra_float_digits: c_int = 1;

/* extra_float_digits has the type utils/float.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::extra_float_digits,
            &raw mut extra_float_digits,
        ];
    }
};

/* Cached constants for degree-based trig functions */
static mut degree_consts_set: bool = false;
static mut sin_30: float8 = 0.0;
static mut one_minus_cos_60: float8 = 0.0;
static mut asin_0_5: float8 = 0.0;
static mut acos_0_5: float8 = 0.0;
static mut atan_1_0: float8 = 0.0;
static mut tan_45: float8 = 0.0;
static mut cot_45: float8 = 0.0;

/*
 * These are intentionally not static; don't "fix" them.  They will never
 * be referenced by other files, much less changed; but we don't want the
 * compiler to know that, else it might try to precompute expressions
 * involving them.  See comments for init_degree_constants().
 *
 * The additional extern declarations are to silence
 * -Wmissing-variable-declarations.
 */
/*
 * The extern declarations have no Rust equivalent.  Exported mutable
 * statics are opaque to the optimizer in the same way: their values are
 * read from memory at each use.
 */
#[unsafe(no_mangle)]
pub static mut degree_c_thirty: float8 = 30.0;
#[unsafe(no_mangle)]
pub static mut degree_c_forty_five: float8 = 45.0;
#[unsafe(no_mangle)]
pub static mut degree_c_sixty: float8 = 60.0;
#[unsafe(no_mangle)]
pub static mut degree_c_one_half: float8 = 0.5;
#[unsafe(no_mangle)]
pub static mut degree_c_one: float8 = 1.0;

/* Local function prototypes */
/*
 * static double sind_q1(double x);
 * static double cosd_q1(double x);
 * static void init_degree_constants(void);
 *
 * Forward declarations have no Rust equivalent.
 */

/*
 * We use these out-of-line ereport() calls to report float overflow,
 * underflow, and zero-divide, because following our usual practice of
 * repeating them at each call site would lead to a lot of code bloat.
 *
 * This does mean that you don't get a useful error location indicator.
 */
#[unsafe(no_mangle)]
#[inline(never)]
pub unsafe extern "C" fn float_overflow_error() {
    pg_func!(float_overflow_error);
    ereport!(
        ERROR,
        errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
        errmsg!("value out of range: overflow")
    );
}

#[unsafe(no_mangle)]
#[inline(never)]
pub unsafe extern "C" fn float_underflow_error() {
    pg_func!(float_underflow_error);
    ereport!(
        ERROR,
        errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
        errmsg!("value out of range: underflow")
    );
}

#[unsafe(no_mangle)]
#[inline(never)]
pub unsafe extern "C" fn float_zero_divide_error() {
    pg_func!(float_zero_divide_error);
    ereport!(
        ERROR,
        errcode(ERRCODE_DIVISION_BY_ZERO),
        errmsg!("division by zero")
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float_overflow_error_ext(escontext: *mut Node) -> float8 {
    pg_func!(float_overflow_error_ext);
    ereturn!(
        escontext,
        0.0,
        errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
        errmsg!("value out of range: overflow")
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float_underflow_error_ext(escontext: *mut Node) -> float8 {
    pg_func!(float_underflow_error_ext);
    ereturn!(
        escontext,
        0.0,
        errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
        errmsg!("value out of range: underflow")
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float_zero_divide_error_ext(escontext: *mut Node) -> float8 {
    pg_func!(float_zero_divide_error_ext);
    ereturn!(
        escontext,
        0.0,
        errcode(ERRCODE_DIVISION_BY_ZERO),
        errmsg!("division by zero")
    );
}

/*
 * Returns -1 if 'val' represents negative infinity, 1 if 'val'
 * represents (positive) infinity, and 0 otherwise. On some platforms,
 * this is equivalent to the isinf() macro, but not everywhere: C99
 * does not specify that isinf() needs to distinguish between positive
 * and negative infinity.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn is_infinite(val: c_double) -> c_int {
    let inf: c_int = isinf(val);

    if inf == 0 {
        0
    } else if val > 0.0 {
        1
    } else {
        -1
    }
}

/* ========== USER I/O ROUTINES ========== */

/*
 *		float4in		- converts "num" to float4
 *
 * Note that this code now uses strtof(), where it used to use strtod().
 *
 * The motivation for using strtof() is to avoid a double-rounding problem:
 * for certain decimal inputs, if you round the input correctly to a double,
 * and then round the double to a float, the result is incorrect in that it
 * does not match the result of rounding the decimal value to float directly.
 *
 * One of the best examples is 7.038531e-26:
 *
 * 0xAE43FDp-107 = 7.03853069185120912085...e-26
 *      midpoint   7.03853100000000022281...e-26
 * 0xAE43FEp-107 = 7.03853130814879132477...e-26
 *
 * making 0xAE43FDp-107 the correct float result, but if you do the conversion
 * via a double, you get
 *
 * 0xAE43FD.7FFFFFF8p-107 = 7.03853099999999907487...e-26
 *               midpoint   7.03853099999999964884...e-26
 * 0xAE43FD.80000000p-107 = 7.03853100000000022281...e-26
 * 0xAE43FD.80000008p-107 = 7.03853100000000137076...e-26
 *
 * so the value rounds to the double exactly on the midpoint between the two
 * nearest floats, and then rounding again to a float gives the incorrect
 * result of 0xAE43FEp-107.
 *
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float4in(fcinfo: FunctionCallInfo) -> Datum {
    let num: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);

    Float4GetDatum(float4in_internal(
        num,
        null_mut(),
        c"real".as_ptr(),
        num,
        (*fcinfo).context,
    ))
}

/*
 * float4in_internal - guts of float4in()
 *
 * This is exposed for use by functions that want a reasonably
 * platform-independent way of inputting floats. The behavior is
 * essentially like strtof + ereturn on error.
 *
 * Uses the same API as float8in_internal below, so most of its
 * comments also apply here, except regarding use in geometric types.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float4in_internal(
    mut num: *mut c_char,
    endptr_p: *mut *mut c_char,
    type_name: *const c_char,
    orig_string: *const c_char,
    escontext: *mut Node,
) -> float4 {
    pg_func!(float4in_internal);
    let mut val: c_float;
    let mut endptr: *mut c_char = null_mut();

    /*
     * endptr points to the first character _after_ the sequence we recognized
     * as a valid floating point number. orig_string points to the original
     * input string.
     */

    /* skip leading whitespace */
    while *num != 0 && isspace(*num as c_uchar as c_int) != 0 {
        num = num.add(1);
    }

    /*
     * Check for an empty-string input to begin with, to avoid the vagaries of
     * strtod() on different platforms.
     */
    if *num == 0 {
        ereturn!(
            escontext,
            0.0,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!(
                "invalid input syntax for type %s: \"%s\"",
                type_name,
                orig_string
            )
        );
    }

    *errno() = 0;
    val = strtof(num, &raw mut endptr);

    /* did we not see anything that looks like a double? */
    if endptr == num || *errno() != 0 {
        let save_errno: c_int = *errno();

        /*
         * C99 requires that strtof() accept NaN, [+-]Infinity, and [+-]Inf,
         * but not all platforms support all of these (and some accept them
         * but set ERANGE anyway...)  Therefore, we check for these inputs
         * ourselves if strtof() fails.
         *
         * Note: C99 also requires hexadecimal input as well as some extended
         * forms of NaN, but we consider these forms unportable and don't try
         * to support them.  You can use 'em if your strtof() takes 'em.
         */
        if pg_strncasecmp(num, c"NaN".as_ptr(), 3) == 0 {
            val = get_float4_nan();
            endptr = num.add(3);
        } else if pg_strncasecmp(num, c"Infinity".as_ptr(), 8) == 0 {
            val = get_float4_infinity();
            endptr = num.add(8);
        } else if pg_strncasecmp(num, c"+Infinity".as_ptr(), 9) == 0 {
            val = get_float4_infinity();
            endptr = num.add(9);
        } else if pg_strncasecmp(num, c"-Infinity".as_ptr(), 9) == 0 {
            val = -get_float4_infinity();
            endptr = num.add(9);
        } else if pg_strncasecmp(num, c"inf".as_ptr(), 3) == 0 {
            val = get_float4_infinity();
            endptr = num.add(3);
        } else if pg_strncasecmp(num, c"+inf".as_ptr(), 4) == 0 {
            val = get_float4_infinity();
            endptr = num.add(4);
        } else if pg_strncasecmp(num, c"-inf".as_ptr(), 4) == 0 {
            val = -get_float4_infinity();
            endptr = num.add(4);
        } else if save_errno == ERANGE {
            /*
             * Some platforms return ERANGE for denormalized numbers (those
             * that are not zero, but are too close to zero to have full
             * precision).  We'd prefer not to throw error for that, so try to
             * detect whether it's a "real" out-of-range condition by checking
             * to see if the result is zero or huge.
             */
            /*
             * The C tests isinf(val) instead of the comparisons with
             * HUGE_VALF under #if !defined(HUGE_VALF).  C99 requires
             * <math.h> to define HUGE_VALF, so that branch is not compiled
             * on any supported platform; pg_sys::libc defines HUGE_VALF.
             *
             * val == 0.0 compares the float widened to double.
             */
            if val as c_double == 0.0 || (val >= HUGE_VALF || val <= -HUGE_VALF) {
                /* see comments in float8in_internal for rationale */
                let errnumber: *mut c_char = pstrdup(num);

                *errnumber.offset(endptr.offset_from(num)) = 0;

                ereturn!(
                    escontext,
                    0.0,
                    errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                    errmsg!("\"%s\" is out of range for type real", errnumber)
                );
            }
        } else {
            ereturn!(
                escontext,
                0.0,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!(
                    "invalid input syntax for type %s: \"%s\"",
                    type_name,
                    orig_string
                )
            );
        }
    }

    /* skip trailing whitespace */
    while *endptr != 0 && isspace(*endptr as c_uchar as c_int) != 0 {
        endptr = endptr.add(1);
    }

    /* report stopping point if wanted, else complain if not end of string */
    if !endptr_p.is_null() {
        *endptr_p = endptr;
    } else if *endptr != 0 {
        ereturn!(
            escontext,
            0.0,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!(
                "invalid input syntax for type %s: \"%s\"",
                type_name,
                orig_string
            )
        );
    }

    val
}

/*
 *		float4out		- converts a float4 number to a string
 *						  using a standard output format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float4out(fcinfo: FunctionCallInfo) -> Datum {
    let num: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let ascii: *mut c_char = palloc(32) as *mut c_char;
    let ndig: c_int = FLT_DIG.wrapping_add(extra_float_digits);

    if extra_float_digits > 0 {
        float_to_shortest_decimal_buf(num, ascii);
        return CStringGetDatum(ascii);
    }

    /* num is passed as a double */
    pg_strfromd(ascii, 32, ndig, num as c_double);
    CStringGetDatum(ascii)
}

/*
 *		float4recv			- converts external binary format to float4
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float4recv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;

    Float4GetDatum(pq_getmsgfloat4(buf))
}

/*
 *		float4send			- converts float4 to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float4send(fcinfo: FunctionCallInfo) -> Datum {
    let num: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendfloat4(buf.as_mut_ptr(), num);
    /* PG_RETURN_BYTEA_P() */
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*
 *		float8in		- converts "num" to float8
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8in(fcinfo: FunctionCallInfo) -> Datum {
    let num: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);

    Float8GetDatum(float8in_internal(
        num,
        null_mut(),
        c"double precision".as_ptr(),
        num,
        (*fcinfo).context,
    ))
}

/*
 * float8in_internal - guts of float8in()
 *
 * This is exposed for use by functions that want a reasonably
 * platform-independent way of inputting doubles.  The behavior is
 * essentially like strtod + ereturn on error, but note the following
 * differences:
 * 1. Both leading and trailing whitespace are skipped.
 * 2. If endptr_p is NULL, we report error if there's trailing junk.
 * Otherwise, it's up to the caller to complain about trailing junk.
 * 3. In event of a syntax error, the report mentions the given type_name
 * and prints orig_string as the input; this is meant to support use of
 * this function with types such as "box" and "point", where what we are
 * parsing here is just a substring of orig_string.
 *
 * If escontext points to an ErrorSaveContext node, that is filled instead
 * of throwing an error; the caller must check SOFT_ERROR_OCCURRED()
 * to detect errors.
 *
 * "num" could validly be declared "const char *", but that results in an
 * unreasonable amount of extra casting both here and in callers, so we don't.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8in_internal(
    mut num: *mut c_char,
    endptr_p: *mut *mut c_char,
    type_name: *const c_char,
    orig_string: *const c_char,
    escontext: *mut Node,
) -> float8 {
    pg_func!(float8in_internal);
    let mut val: c_double;
    let mut endptr: *mut c_char = null_mut();

    /* skip leading whitespace */
    while *num != 0 && isspace(*num as c_uchar as c_int) != 0 {
        num = num.add(1);
    }

    /*
     * Check for an empty-string input to begin with, to avoid the vagaries of
     * strtod() on different platforms.
     */
    if *num == 0 {
        ereturn!(
            escontext,
            0.0,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!(
                "invalid input syntax for type %s: \"%s\"",
                type_name,
                orig_string
            )
        );
    }

    *errno() = 0;
    val = strtod(num, &raw mut endptr);

    /* did we not see anything that looks like a double? */
    if endptr == num || *errno() != 0 {
        let save_errno: c_int = *errno();

        /*
         * C99 requires that strtod() accept NaN, [+-]Infinity, and [+-]Inf,
         * but not all platforms support all of these (and some accept them
         * but set ERANGE anyway...)  Therefore, we check for these inputs
         * ourselves if strtod() fails.
         *
         * Note: C99 also requires hexadecimal input as well as some extended
         * forms of NaN, but we consider these forms unportable and don't try
         * to support them.  You can use 'em if your strtod() takes 'em.
         */
        if pg_strncasecmp(num, c"NaN".as_ptr(), 3) == 0 {
            val = get_float8_nan();
            endptr = num.add(3);
        } else if pg_strncasecmp(num, c"Infinity".as_ptr(), 8) == 0 {
            val = get_float8_infinity();
            endptr = num.add(8);
        } else if pg_strncasecmp(num, c"+Infinity".as_ptr(), 9) == 0 {
            val = get_float8_infinity();
            endptr = num.add(9);
        } else if pg_strncasecmp(num, c"-Infinity".as_ptr(), 9) == 0 {
            val = -get_float8_infinity();
            endptr = num.add(9);
        } else if pg_strncasecmp(num, c"inf".as_ptr(), 3) == 0 {
            val = get_float8_infinity();
            endptr = num.add(3);
        } else if pg_strncasecmp(num, c"+inf".as_ptr(), 4) == 0 {
            val = get_float8_infinity();
            endptr = num.add(4);
        } else if pg_strncasecmp(num, c"-inf".as_ptr(), 4) == 0 {
            val = -get_float8_infinity();
            endptr = num.add(4);
        } else if save_errno == ERANGE {
            /*
             * Some platforms return ERANGE for denormalized numbers (those
             * that are not zero, but are too close to zero to have full
             * precision).  We'd prefer not to throw error for that, so try to
             * detect whether it's a "real" out-of-range condition by checking
             * to see if the result is zero or huge.
             *
             * On error, we intentionally complain about double precision not
             * the given type name, and we print only the part of the string
             * that is the current number.
             */
            if val == 0.0 || val >= HUGE_VAL || val <= -HUGE_VAL {
                let errnumber: *mut c_char = pstrdup(num);

                *errnumber.offset(endptr.offset_from(num)) = 0;
                ereturn!(
                    escontext,
                    0.0,
                    errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                    errmsg!(
                        "\"%s\" is out of range for type double precision",
                        errnumber
                    )
                );
            }
        } else {
            ereturn!(
                escontext,
                0.0,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!(
                    "invalid input syntax for type %s: \"%s\"",
                    type_name,
                    orig_string
                )
            );
        }
    }

    /* skip trailing whitespace */
    while *endptr != 0 && isspace(*endptr as c_uchar as c_int) != 0 {
        endptr = endptr.add(1);
    }

    /* report stopping point if wanted, else complain if not end of string */
    if !endptr_p.is_null() {
        *endptr_p = endptr;
    } else if *endptr != 0 {
        ereturn!(
            escontext,
            0.0,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!(
                "invalid input syntax for type %s: \"%s\"",
                type_name,
                orig_string
            )
        );
    }

    val
}

/*
 *		float8out		- converts float8 number to a string
 *						  using a standard output format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8out(fcinfo: FunctionCallInfo) -> Datum {
    let num: float8 = PG_GETARG_FLOAT8(fcinfo, 0);

    CStringGetDatum(float8out_internal(num))
}

/*
 * float8out_internal - guts of float8out()
 *
 * This is exposed for use by functions that want a reasonably
 * platform-independent way of outputting doubles.
 * The result is always palloc'd.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8out_internal(num: c_double) -> *mut c_char {
    let ascii: *mut c_char = palloc(32) as *mut c_char;
    let ndig: c_int = DBL_DIG.wrapping_add(extra_float_digits);

    if extra_float_digits > 0 {
        double_to_shortest_decimal_buf(num, ascii);
        return ascii;
    }

    pg_strfromd(ascii, 32, ndig, num);
    ascii
}

/*
 *		float8recv			- converts external binary format to float8
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8recv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;

    Float8GetDatum(pq_getmsgfloat8(buf))
}

/*
 *		float8send			- converts float8 to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8send(fcinfo: FunctionCallInfo) -> Datum {
    let num: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendfloat8(buf.as_mut_ptr(), num);
    /* PG_RETURN_BYTEA_P() */
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/* ========== PUBLIC ROUTINES ========== */

/*
 *		======================
 *		FLOAT4 BASE OPERATIONS
 *		======================
 */

/*
 *		float4abs		- returns |arg1| (absolute value)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float4abs(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);

    Float4GetDatum(fabsf(arg1))
}

/*
 *		float4um		- returns -arg1 (unary minus)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float4um(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let result: float4;

    result = -arg1;
    Float4GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float4up(fcinfo: FunctionCallInfo) -> Datum {
    let arg: float4 = PG_GETARG_FLOAT4(fcinfo, 0);

    Float4GetDatum(arg)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float4larger(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let arg2: float4 = PG_GETARG_FLOAT4(fcinfo, 1);
    let result: float4;

    if float4_gt(arg1, arg2) {
        result = arg1;
    } else {
        result = arg2;
    }
    Float4GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float4smaller(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let arg2: float4 = PG_GETARG_FLOAT4(fcinfo, 1);
    let result: float4;

    if float4_lt(arg1, arg2) {
        result = arg1;
    } else {
        result = arg2;
    }
    Float4GetDatum(result)
}

/*
 *		======================
 *		FLOAT8 BASE OPERATIONS
 *		======================
 */

/*
 *		float8abs		- returns |arg1| (absolute value)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8abs(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);

    Float8GetDatum(fabs(arg1))
}

/*
 *		float8um		- returns -arg1 (unary minus)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8um(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;

    result = -arg1;
    Float8GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8up(fcinfo: FunctionCallInfo) -> Datum {
    let arg: float8 = PG_GETARG_FLOAT8(fcinfo, 0);

    Float8GetDatum(arg)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8larger(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);
    let result: float8;

    if float8_gt(arg1, arg2) {
        result = arg1;
    } else {
        result = arg2;
    }
    Float8GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8smaller(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);
    let result: float8;

    if float8_lt(arg1, arg2) {
        result = arg1;
    } else {
        result = arg2;
    }
    Float8GetDatum(result)
}

/*
 *		====================
 *		ARITHMETIC OPERATORS
 *		====================
 */

/*
 *		float4pl		- returns arg1 + arg2
 *		float4mi		- returns arg1 - arg2
 *		float4mul		- returns arg1 * arg2
 *		float4div		- returns arg1 / arg2
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float4pl(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let arg2: float4 = PG_GETARG_FLOAT4(fcinfo, 1);

    Float4GetDatum(float4_pl(arg1, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float4mi(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let arg2: float4 = PG_GETARG_FLOAT4(fcinfo, 1);

    Float4GetDatum(float4_mi(arg1, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float4mul(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let arg2: float4 = PG_GETARG_FLOAT4(fcinfo, 1);

    Float4GetDatum(float4_mul(arg1, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float4div(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let arg2: float4 = PG_GETARG_FLOAT4(fcinfo, 1);

    Float4GetDatum(float4_div(arg1, arg2))
}

/*
 *		float8pl		- returns arg1 + arg2
 *		float8mi		- returns arg1 - arg2
 *		float8mul		- returns arg1 * arg2
 *		float8div		- returns arg1 / arg2
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8pl(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);

    Float8GetDatum(float8_pl(arg1, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8mi(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);

    Float8GetDatum(float8_mi(arg1, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8mul(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);

    Float8GetDatum(float8_mul(arg1, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8div(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);

    Float8GetDatum(float8_div(arg1, arg2))
}

/*
 *		====================
 *		COMPARISON OPERATORS
 *		====================
 */

/*
 *		float4{eq,ne,lt,le,gt,ge}		- float4/float4 comparison operations
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float4_cmp_internal(a: float4, b: float4) -> c_int {
    if float4_gt(a, b) {
        return 1;
    }
    if float4_lt(a, b) {
        return -1;
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float4eq(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let arg2: float4 = PG_GETARG_FLOAT4(fcinfo, 1);

    BoolGetDatum(float4_eq(arg1, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float4ne(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let arg2: float4 = PG_GETARG_FLOAT4(fcinfo, 1);

    BoolGetDatum(float4_ne(arg1, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float4lt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let arg2: float4 = PG_GETARG_FLOAT4(fcinfo, 1);

    BoolGetDatum(float4_lt(arg1, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float4le(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let arg2: float4 = PG_GETARG_FLOAT4(fcinfo, 1);

    BoolGetDatum(float4_le(arg1, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float4gt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let arg2: float4 = PG_GETARG_FLOAT4(fcinfo, 1);

    BoolGetDatum(float4_gt(arg1, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float4ge(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let arg2: float4 = PG_GETARG_FLOAT4(fcinfo, 1);

    BoolGetDatum(float4_ge(arg1, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btfloat4cmp(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let arg2: float4 = PG_GETARG_FLOAT4(fcinfo, 1);

    Int32GetDatum(float4_cmp_internal(arg1, arg2))
}

/*
 * Static in the C, but stored in a C function pointer, so it has the C ABI.
 */
#[allow(unused_variables)]
unsafe extern "C" fn btfloat4fastcmp(x: Datum, y: Datum, ssup: SortSupport) -> c_int {
    let arg1: float4 = DatumGetFloat4(x);
    let arg2: float4 = DatumGetFloat4(y);

    float4_cmp_internal(arg1, arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btfloat4sortsupport(fcinfo: FunctionCallInfo) -> Datum {
    let ssup: SortSupport = PG_GETARG_POINTER(fcinfo, 0) as SortSupport;

    (*ssup).comparator = Some(btfloat4fastcmp);
    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 *		float8{eq,ne,lt,le,gt,ge}		- float8/float8 comparison operations
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8_cmp_internal(a: float8, b: float8) -> c_int {
    if float8_gt(a, b) {
        return 1;
    }
    if float8_lt(a, b) {
        return -1;
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8eq(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);

    BoolGetDatum(float8_eq(arg1, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8ne(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);

    BoolGetDatum(float8_ne(arg1, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8lt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);

    BoolGetDatum(float8_lt(arg1, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8le(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);

    BoolGetDatum(float8_le(arg1, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8gt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);

    BoolGetDatum(float8_gt(arg1, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8ge(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);

    BoolGetDatum(float8_ge(arg1, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btfloat8cmp(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);

    Int32GetDatum(float8_cmp_internal(arg1, arg2))
}

/*
 * Static in the C, but stored in a C function pointer, so it has the C ABI.
 */
#[allow(unused_variables)]
unsafe extern "C" fn btfloat8fastcmp(x: Datum, y: Datum, ssup: SortSupport) -> c_int {
    let arg1: float8 = DatumGetFloat8(x);
    let arg2: float8 = DatumGetFloat8(y);

    float8_cmp_internal(arg1, arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btfloat8sortsupport(fcinfo: FunctionCallInfo) -> Datum {
    let ssup: SortSupport = PG_GETARG_POINTER(fcinfo, 0) as SortSupport;

    (*ssup).comparator = Some(btfloat8fastcmp);
    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btfloat48cmp(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);

    /* widen float4 to float8 and then compare */
    Int32GetDatum(float8_cmp_internal(arg1 as float8, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btfloat84cmp(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float4 = PG_GETARG_FLOAT4(fcinfo, 1);

    /* widen float4 to float8 and then compare */
    Int32GetDatum(float8_cmp_internal(arg1, arg2 as float8))
}

/*
 * in_range support function for float8.
 *
 * Note: we needn't supply a float8_float4 variant, as implicit coercion
 * of the offset value takes care of that scenario just as well.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn in_range_float8_float8(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(in_range_float8_float8);
    let val: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let base: float8 = PG_GETARG_FLOAT8(fcinfo, 1);
    let offset: float8 = PG_GETARG_FLOAT8(fcinfo, 2);
    let sub: bool = PG_GETARG_BOOL(fcinfo, 3);
    let less: bool = PG_GETARG_BOOL(fcinfo, 4);
    let sum: float8;

    /*
     * Reject negative or NaN offset.  Negative is per spec, and NaN is
     * because appropriate semantics for that seem non-obvious.
     */
    if isnan(offset) != 0 || offset < 0.0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PRECEDING_OR_FOLLOWING_SIZE),
            errmsg!("invalid preceding or following size in window function")
        );
    }

    /*
     * Deal with cases where val and/or base is NaN, following the rule that
     * NaN sorts after non-NaN (cf float8_cmp_internal).  The offset cannot
     * affect the conclusion.
     */
    if isnan(val) != 0 {
        if isnan(base) != 0 {
            return BoolGetDatum(true); /* NAN = NAN */
        } else {
            return BoolGetDatum(!less); /* NAN > non-NAN */
        }
    } else if isnan(base) != 0 {
        return BoolGetDatum(less); /* non-NAN < NAN */
    }

    /*
     * Deal with cases where both base and offset are infinite, and computing
     * base +/- offset would produce NaN.  This corresponds to a window frame
     * whose boundary infinitely precedes +inf or infinitely follows -inf,
     * which is not well-defined.  For consistency with other cases involving
     * infinities, such as the fact that +inf infinitely follows +inf, we
     * choose to assume that +inf infinitely precedes +inf and -inf infinitely
     * follows -inf, and therefore that all finite and infinite values are in
     * such a window frame.
     *
     * offset is known positive, so we need only check the sign of base in
     * this test.
     */
    if isinf(offset) != 0 && isinf(base) != 0 && (if sub { base > 0.0 } else { base < 0.0 }) {
        return BoolGetDatum(true);
    }

    /*
     * Otherwise it should be safe to compute base +/- offset.  We trust the
     * FPU to cope if an input is +/-inf or the true sum would overflow, and
     * produce a suitably signed infinity, which will compare properly against
     * val whether or not that's infinity.
     */
    if sub {
        sum = base - offset;
    } else {
        sum = base + offset;
    }

    if less {
        BoolGetDatum(val <= sum)
    } else {
        BoolGetDatum(val >= sum)
    }
}

/*
 * in_range support function for float4.
 *
 * We would need a float4_float8 variant in any case, so we supply that and
 * let implicit coercion take care of the float4_float4 case.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn in_range_float4_float8(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(in_range_float4_float8);
    let val: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let base: float4 = PG_GETARG_FLOAT4(fcinfo, 1);
    let offset: float8 = PG_GETARG_FLOAT8(fcinfo, 2);
    let sub: bool = PG_GETARG_BOOL(fcinfo, 3);
    let less: bool = PG_GETARG_BOOL(fcinfo, 4);
    let sum: float8;

    /*
     * Reject negative or NaN offset.  Negative is per spec, and NaN is
     * because appropriate semantics for that seem non-obvious.
     */
    if isnan(offset) != 0 || offset < 0.0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PRECEDING_OR_FOLLOWING_SIZE),
            errmsg!("invalid preceding or following size in window function")
        );
    }

    /*
     * Deal with cases where val and/or base is NaN, following the rule that
     * NaN sorts after non-NaN (cf float8_cmp_internal).  The offset cannot
     * affect the conclusion.
     */
    /* isnan() and isinf() of a float: widening to double keeps the class */
    if isnan(val as c_double) != 0 {
        if isnan(base as c_double) != 0 {
            return BoolGetDatum(true); /* NAN = NAN */
        } else {
            return BoolGetDatum(!less); /* NAN > non-NAN */
        }
    } else if isnan(base as c_double) != 0 {
        return BoolGetDatum(less); /* non-NAN < NAN */
    }

    /*
     * Deal with cases where both base and offset are infinite, and computing
     * base +/- offset would produce NaN.  This corresponds to a window frame
     * whose boundary infinitely precedes +inf or infinitely follows -inf,
     * which is not well-defined.  For consistency with other cases involving
     * infinities, such as the fact that +inf infinitely follows +inf, we
     * choose to assume that +inf infinitely precedes +inf and -inf infinitely
     * follows -inf, and therefore that all finite and infinite values are in
     * such a window frame.
     *
     * offset is known positive, so we need only check the sign of base in
     * this test.
     */
    /* base > 0 and base < 0 compare in float: the int 0 converts to float */
    if isinf(offset) != 0
        && isinf(base as c_double) != 0
        && (if sub { base > 0.0f32 } else { base < 0.0f32 })
    {
        return BoolGetDatum(true);
    }

    /*
     * Otherwise it should be safe to compute base +/- offset.  We trust the
     * FPU to cope if an input is +/-inf or the true sum would overflow, and
     * produce a suitably signed infinity, which will compare properly against
     * val whether or not that's infinity.
     */
    /* base is widened to double, and the sum is a double sum */
    if sub {
        sum = base as float8 - offset;
    } else {
        sum = base as float8 + offset;
    }

    /* val is widened to double for the comparison */
    if less {
        BoolGetDatum(val as float8 <= sum)
    } else {
        BoolGetDatum(val as float8 >= sum)
    }
}

/*
 *		===================
 *		CONVERSION ROUTINES
 *		===================
 */

/*
 *		ftod			- converts a float4 number to a float8 number
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ftod(fcinfo: FunctionCallInfo) -> Datum {
    let num: float4 = PG_GETARG_FLOAT4(fcinfo, 0);

    Float8GetDatum(num as float8)
}

/*
 *		dtof			- converts a float8 number to a float4 number
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dtof(fcinfo: FunctionCallInfo) -> Datum {
    let num: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float4;

    /* rounds to nearest; a value beyond float's range becomes an infinity */
    result = num as float4;
    if unlikely(isinf(result as c_double) != 0) && isinf(num) == 0 {
        float_overflow_error_ext((*fcinfo).context);
    }
    if unlikely(result == 0.0f32) && num != 0.0 {
        float_underflow_error_ext((*fcinfo).context);
    }

    Float4GetDatum(result)
}

/*
 *		dtoi4			- converts a float8 number to an int4 number
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dtoi4(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(dtoi4);
    let mut num: float8 = PG_GETARG_FLOAT8(fcinfo, 0);

    /*
     * Get rid of any fractional part in the input.  This is so we don't fail
     * on just-out-of-range values that would round into range.  Note
     * assumption that rint() will pass through a NaN or Inf unchanged.
     */
    num = rint(num);

    /* Range check */
    if unlikely(isnan(num) != 0 || !FLOAT8_FITS_IN_INT32(num)) {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("integer out of range")
        );
    }

    /* in range: the check above leaves only values the conversion defines */
    Int32GetDatum(num as int32)
}

/*
 *		dtoi2			- converts a float8 number to an int2 number
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dtoi2(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(dtoi2);
    let mut num: float8 = PG_GETARG_FLOAT8(fcinfo, 0);

    /*
     * Get rid of any fractional part in the input.  This is so we don't fail
     * on just-out-of-range values that would round into range.  Note
     * assumption that rint() will pass through a NaN or Inf unchanged.
     */
    num = rint(num);

    /* Range check */
    if unlikely(isnan(num) != 0 || !FLOAT8_FITS_IN_INT16(num)) {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("smallint out of range")
        );
    }

    /* in range: the check above leaves only values the conversion defines */
    Int16GetDatum(num as int16)
}

/*
 *		i4tod			- converts an int4 number to a float8 number
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn i4tod(fcinfo: FunctionCallInfo) -> Datum {
    let num: int32 = PG_GETARG_INT32(fcinfo, 0);

    Float8GetDatum(num as float8)
}

/*
 *		i2tod			- converts an int2 number to a float8 number
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn i2tod(fcinfo: FunctionCallInfo) -> Datum {
    let num: int16 = PG_GETARG_INT16(fcinfo, 0);

    Float8GetDatum(num as float8)
}

/*
 *		ftoi4			- converts a float4 number to an int4 number
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ftoi4(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(ftoi4);
    let mut num: float4 = PG_GETARG_FLOAT4(fcinfo, 0);

    /*
     * Get rid of any fractional part in the input.  This is so we don't fail
     * on just-out-of-range values that would round into range.  Note
     * assumption that rint() will pass through a NaN or Inf unchanged.
     */
    /* rint() takes and returns a double; the result is stored back in float */
    num = rint(num as c_double) as float4;

    /* Range check */
    /* isnan() of a float: widening to double keeps a NaN a NaN */
    if unlikely(isnan(num as c_double) != 0 || !FLOAT4_FITS_IN_INT32(num)) {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("integer out of range")
        );
    }

    /* in range: the check above leaves only values the conversion defines */
    Int32GetDatum(num as int32)
}

/*
 *		ftoi2			- converts a float4 number to an int2 number
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ftoi2(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(ftoi2);
    let mut num: float4 = PG_GETARG_FLOAT4(fcinfo, 0);

    /*
     * Get rid of any fractional part in the input.  This is so we don't fail
     * on just-out-of-range values that would round into range.  Note
     * assumption that rint() will pass through a NaN or Inf unchanged.
     */
    /* rint() takes and returns a double; the result is stored back in float */
    num = rint(num as c_double) as float4;

    /* Range check */
    /* isnan() of a float: widening to double keeps a NaN a NaN */
    if unlikely(isnan(num as c_double) != 0 || !FLOAT4_FITS_IN_INT16(num)) {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("smallint out of range")
        );
    }

    /* in range: the check above leaves only values the conversion defines */
    Int16GetDatum(num as int16)
}

/*
 *		i4tof			- converts an int4 number to a float4 number
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn i4tof(fcinfo: FunctionCallInfo) -> Datum {
    let num: int32 = PG_GETARG_INT32(fcinfo, 0);

    /* int32 to float, rounded to nearest as the C conversion does */
    Float4GetDatum(num as float4)
}

/*
 *		i2tof			- converts an int2 number to a float4 number
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn i2tof(fcinfo: FunctionCallInfo) -> Datum {
    let num: int16 = PG_GETARG_INT16(fcinfo, 0);

    Float4GetDatum(num as float4)
}

/*
 *		=======================
 *		RANDOM FLOAT8 OPERATORS
 *		=======================
 */

/*
 *		dround			- returns	ROUND(arg1)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dround(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);

    Float8GetDatum(rint(arg1))
}

/*
 *		dceil			- returns the smallest integer greater than or
 *						  equal to the specified float
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dceil(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);

    Float8GetDatum(ceil(arg1))
}

/*
 *		dfloor			- returns the largest integer lesser than or
 *						  equal to the specified float
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dfloor(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);

    Float8GetDatum(floor(arg1))
}

/*
 *		dsign			- returns -1 if the argument is less than 0, 0
 *						  if the argument is equal to 0, and 1 if the
 *						  argument is greater than zero.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsign(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;

    /* the int 0 converts to double for each comparison */
    if arg1 > 0.0 {
        result = 1.0;
    } else if arg1 < 0.0 {
        result = -1.0;
    } else {
        result = 0.0;
    }

    Float8GetDatum(result)
}

/*
 *		dtrunc			- returns truncation-towards-zero of arg1,
 *						  arg1 >= 0 ... the greatest integer less
 *										than or equal to arg1
 *						  arg1 < 0	... the least integer greater
 *										than or equal to arg1
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dtrunc(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;

    if arg1 >= 0.0 {
        result = floor(arg1);
    } else {
        result = -floor(-arg1);
    }

    Float8GetDatum(result)
}

/*
 *		dsqrt			- returns square root of arg1
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsqrt(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(dsqrt);
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;

    if arg1 < 0.0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_ARGUMENT_FOR_POWER_FUNCTION),
            errmsg!("cannot take square root of a negative number")
        );
    }

    result = sqrt(arg1);
    if unlikely(isinf(result) != 0) && isinf(arg1) == 0 {
        float_overflow_error();
    }
    if unlikely(result == 0.0) && arg1 != 0.0 {
        float_underflow_error();
    }

    Float8GetDatum(result)
}

/*
 *		dcbrt			- returns cube root of arg1
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dcbrt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;

    result = cbrt(arg1);
    if unlikely(isinf(result) != 0) && isinf(arg1) == 0 {
        float_overflow_error();
    }
    if unlikely(result == 0.0) && arg1 != 0.0 {
        float_underflow_error();
    }

    Float8GetDatum(result)
}

/*
 *		dpow			- returns pow(arg1,arg2)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dpow(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(dpow);
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);
    let mut result: float8;

    /*
     * The POSIX spec says that NaN ^ 0 = 1, and 1 ^ NaN = 1, while all other
     * cases with NaN inputs yield NaN (with no error).  Many older platforms
     * get one or more of these cases wrong, so deal with them via explicit
     * logic rather than trusting pow(3).
     */
    if isnan(arg1) != 0 {
        if isnan(arg2) != 0 || arg2 != 0.0 {
            return Float8GetDatum(get_float8_nan());
        }
        return Float8GetDatum(1.0);
    }
    if isnan(arg2) != 0 {
        if arg1 != 1.0 {
            return Float8GetDatum(get_float8_nan());
        }
        return Float8GetDatum(1.0);
    }

    /*
     * The SQL spec requires that we emit a particular SQLSTATE error code for
     * certain error conditions.  Specifically, we don't return a
     * divide-by-zero error code for 0 ^ -1.
     */
    /* the int 0 converts to double for each comparison */
    if arg1 == 0.0 && arg2 < 0.0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_ARGUMENT_FOR_POWER_FUNCTION),
            errmsg!("zero raised to a negative power is undefined")
        );
    }
    if arg1 < 0.0 && floor(arg2) != arg2 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_ARGUMENT_FOR_POWER_FUNCTION),
            errmsg!("a negative number raised to a non-integer power yields a complex result")
        );
    }

    /*
     * We don't trust the platform's pow() to handle infinity cases per POSIX
     * spec either, so deal with those explicitly too.  It's easier to handle
     * infinite y first, so that it doesn't matter if x is also infinite.
     */
    if isinf(arg2) != 0 {
        let absx: float8 = fabs(arg1);

        if absx == 1.0 {
            result = 1.0;
        } else if arg2 > 0.0 {
            /* y = +Inf */
            if absx > 1.0 {
                result = arg2;
            } else {
                result = 0.0;
            }
        } else {
            /* y = -Inf */
            if absx > 1.0 {
                result = 0.0;
            } else {
                result = -arg2;
            }
        }
    } else if isinf(arg1) != 0 {
        if arg2 == 0.0 {
            result = 1.0;
        } else if arg1 > 0.0 {
            /* x = +Inf */
            if arg2 > 0.0 {
                result = arg1;
            } else {
                result = 0.0;
            }
        } else {
            /* x = -Inf */
            /*
             * Per POSIX, the sign of the result depends on whether y is an
             * odd integer.  Since x < 0, we already know from the previous
             * domain check that y is an integer.  It is odd if y/2 is not
             * also an integer.
             */
            /* the int 2 converts to double */
            let halfy: float8 = arg2 / 2.0; /* should be computed exactly */
            let yisoddinteger: bool = floor(halfy) != halfy;

            if arg2 > 0.0 {
                result = if yisoddinteger { arg1 } else { -arg1 };
            } else {
                result = if yisoddinteger { -0.0 } else { 0.0 };
            }
        }
    } else {
        /*
         * pow() sets errno on only some platforms, depending on whether it
         * follows _IEEE_, _POSIX_, _XOPEN_, or _SVID_, so we must check both
         * errno and invalid output values.  (We can't rely on just the
         * latter, either; some old platforms return a large-but-finite
         * HUGE_VAL when reporting overflow.)
         */
        *errno() = 0;
        result = pow(arg1, arg2);
        if *errno() == EDOM || isnan(result) != 0 {
            /*
             * We handled all possible domain errors above, so this should be
             * impossible.  However, old glibc versions on x86 have a bug that
             * causes them to fail this way for abs(y) greater than 2^63:
             *
             * https://sourceware.org/bugzilla/show_bug.cgi?id=3866
             *
             * Hence, if we get here, assume y is finite but large (large
             * enough to be certainly even). The result should be 0 if x == 0,
             * 1.0 if abs(x) == 1.0, otherwise an overflow or underflow error.
             */
            if arg1 == 0.0 {
                result = 0.0; /* we already verified y is positive */
            } else {
                let absx: float8 = fabs(arg1);

                if absx == 1.0 {
                    result = 1.0;
                } else if if arg2 >= 0.0 { absx > 1.0 } else { absx < 1.0 } {
                    float_overflow_error();
                } else {
                    float_underflow_error();
                }
            }
        } else if *errno() == ERANGE {
            if result != 0.0 {
                float_overflow_error();
            } else {
                float_underflow_error();
            }
        } else {
            if unlikely(isinf(result) != 0) {
                float_overflow_error();
            }
            if unlikely(result == 0.0) && arg1 != 0.0 {
                float_underflow_error();
            }
        }
    }

    Float8GetDatum(result)
}

/*
 *		dexp			- returns the exponential function of arg1
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dexp(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;

    /*
     * Handle NaN and Inf cases explicitly.  This avoids needing to assume
     * that the platform's exp() conforms to POSIX for these cases, and it
     * removes some edge cases for the overflow checks below.
     */
    if isnan(arg1) != 0 {
        result = arg1;
    } else if isinf(arg1) != 0 {
        /* Per POSIX, exp(-Inf) is 0 */
        /* the int 0 converts to double */
        result = if arg1 > 0.0 { arg1 } else { 0.0 };
    } else {
        /*
         * On some platforms, exp() will not set errno but just return Inf or
         * zero to report overflow/underflow; therefore, test both cases.
         */
        *errno() = 0;
        result = exp(arg1);
        if unlikely(*errno() == ERANGE) {
            if result != 0.0 {
                float_overflow_error();
            } else {
                float_underflow_error();
            }
        } else if unlikely(isinf(result) != 0) {
            float_overflow_error();
        } else if unlikely(result == 0.0) {
            float_underflow_error();
        }
    }

    Float8GetDatum(result)
}

/*
 *		dlog1			- returns the natural logarithm of arg1
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dlog1(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(dlog1);
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;

    /*
     * Emit particular SQLSTATE error codes for ln(). This is required by the
     * SQL standard.
     */
    if arg1 == 0.0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_ARGUMENT_FOR_LOG),
            errmsg!("cannot take logarithm of zero")
        );
    }
    if arg1 < 0.0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_ARGUMENT_FOR_LOG),
            errmsg!("cannot take logarithm of a negative number")
        );
    }

    result = log(arg1);
    if unlikely(isinf(result) != 0) && isinf(arg1) == 0 {
        float_overflow_error();
    }
    if unlikely(result == 0.0) && arg1 != 1.0 {
        float_underflow_error();
    }

    Float8GetDatum(result)
}

/*
 *		dlog10			- returns the base 10 logarithm of arg1
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dlog10(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(dlog10);
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;

    /*
     * Emit particular SQLSTATE error codes for log(). The SQL spec doesn't
     * define log(), but it does define ln(), so it makes sense to emit the
     * same error code for an analogous error condition.
     */
    if arg1 == 0.0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_ARGUMENT_FOR_LOG),
            errmsg!("cannot take logarithm of zero")
        );
    }
    if arg1 < 0.0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_ARGUMENT_FOR_LOG),
            errmsg!("cannot take logarithm of a negative number")
        );
    }

    result = log10(arg1);
    if unlikely(isinf(result) != 0) && isinf(arg1) == 0 {
        float_overflow_error();
    }
    if unlikely(result == 0.0) && arg1 != 1.0 {
        float_underflow_error();
    }

    Float8GetDatum(result)
}

/*
 *		dacos			- returns the arccos of arg1 (radians)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dacos(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(dacos);
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;

    /* Per the POSIX spec, return NaN if the input is NaN */
    if isnan(arg1) != 0 {
        return Float8GetDatum(get_float8_nan());
    }

    /*
     * The principal branch of the inverse cosine function maps values in the
     * range [-1, 1] to values in the range [0, Pi], so we should reject any
     * inputs outside that range and the result will always be finite.
     */
    if arg1 < -1.0 || arg1 > 1.0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("input is out of range")
        );
    }

    result = acos(arg1);
    if unlikely(isinf(result) != 0) {
        float_overflow_error();
    }

    Float8GetDatum(result)
}

/*
 *		dasin			- returns the arcsin of arg1 (radians)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dasin(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(dasin);
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;

    /* Per the POSIX spec, return NaN if the input is NaN */
    if isnan(arg1) != 0 {
        return Float8GetDatum(get_float8_nan());
    }

    /*
     * The principal branch of the inverse sine function maps values in the
     * range [-1, 1] to values in the range [-Pi/2, Pi/2], so we should reject
     * any inputs outside that range and the result will always be finite.
     */
    if arg1 < -1.0 || arg1 > 1.0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("input is out of range")
        );
    }

    result = asin(arg1);
    if unlikely(isinf(result) != 0) {
        float_overflow_error();
    }

    Float8GetDatum(result)
}

/*
 *		datan			- returns the arctan of arg1 (radians)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn datan(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;

    /* Per the POSIX spec, return NaN if the input is NaN */
    if isnan(arg1) != 0 {
        return Float8GetDatum(get_float8_nan());
    }

    /*
     * The principal branch of the inverse tangent function maps all inputs to
     * values in the range [-Pi/2, Pi/2], so the result should always be
     * finite, even if the input is infinite.
     */
    result = atan(arg1);
    if unlikely(isinf(result) != 0) {
        float_overflow_error();
    }

    Float8GetDatum(result)
}

/*
 *		atan2			- returns the arctan of arg1/arg2 (radians)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn datan2(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);
    let result: float8;

    /* Per the POSIX spec, return NaN if either input is NaN */
    if isnan(arg1) != 0 || isnan(arg2) != 0 {
        return Float8GetDatum(get_float8_nan());
    }

    /*
     * atan2 maps all inputs to values in the range [-Pi, Pi], so the result
     * should always be finite, even if the inputs are infinite.
     */
    result = atan2(arg1, arg2);
    if unlikely(isinf(result) != 0) {
        float_overflow_error();
    }

    Float8GetDatum(result)
}

/*
 *		dcos			- returns the cosine of arg1 (radians)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dcos(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(dcos);
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;

    /* Per the POSIX spec, return NaN if the input is NaN */
    if isnan(arg1) != 0 {
        return Float8GetDatum(get_float8_nan());
    }

    /*
     * cos() is periodic and so theoretically can work for all finite inputs,
     * but some implementations may choose to throw error if the input is so
     * large that there are no significant digits in the result.  So we should
     * check for errors.  POSIX allows an error to be reported either via
     * errno or via fetestexcept(), but currently we only support checking
     * errno.  (fetestexcept() is rumored to report underflow unreasonably
     * early on some platforms, so it's not clear that believing it would be a
     * net improvement anyway.)
     *
     * For infinite inputs, POSIX specifies that the trigonometric functions
     * should return a domain error; but we won't notice that unless the
     * platform reports via errno, so also explicitly test for infinite
     * inputs.
     */
    *errno() = 0;
    result = cos(arg1);
    if *errno() != 0 || isinf(arg1) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("input is out of range")
        );
    }
    if unlikely(isinf(result) != 0) {
        float_overflow_error();
    }

    Float8GetDatum(result)
}

/*
 *		dcot			- returns the cotangent of arg1 (radians)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dcot(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(dcot);
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let mut result: float8;

    /* Per the POSIX spec, return NaN if the input is NaN */
    if isnan(arg1) != 0 {
        return Float8GetDatum(get_float8_nan());
    }

    /* Be sure to throw an error if the input is infinite --- see dcos() */
    *errno() = 0;
    result = tan(arg1);
    if *errno() != 0 || isinf(arg1) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("input is out of range")
        );
    }

    result = 1.0 / result;
    /* Not checking for overflow because cot(0) == Inf */

    Float8GetDatum(result)
}

/*
 *		dsin			- returns the sine of arg1 (radians)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsin(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(dsin);
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;

    /* Per the POSIX spec, return NaN if the input is NaN */
    if isnan(arg1) != 0 {
        return Float8GetDatum(get_float8_nan());
    }

    /* Be sure to throw an error if the input is infinite --- see dcos() */
    *errno() = 0;
    result = sin(arg1);
    if *errno() != 0 || isinf(arg1) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("input is out of range")
        );
    }
    if unlikely(isinf(result) != 0) {
        float_overflow_error();
    }

    Float8GetDatum(result)
}

/*
 *		dtan			- returns the tangent of arg1 (radians)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dtan(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(dtan);
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;

    /* Per the POSIX spec, return NaN if the input is NaN */
    if isnan(arg1) != 0 {
        return Float8GetDatum(get_float8_nan());
    }

    /* Be sure to throw an error if the input is infinite --- see dcos() */
    *errno() = 0;
    result = tan(arg1);
    if *errno() != 0 || isinf(arg1) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("input is out of range")
        );
    }
    /* Not checking for overflow because tan(pi/2) == Inf */

    Float8GetDatum(result)
}

/* ========== DEGREE-BASED TRIGONOMETRIC FUNCTIONS ========== */

/*
 * Initialize the cached constants declared at the head of this file
 * (sin_30 etc).  The fact that we need those at all, let alone need this
 * Rube-Goldberg-worthy method of initializing them, is because there are
 * compilers out there that will precompute expressions such as sin(constant)
 * using a sin() function different from what will be used at runtime.  If we
 * want exact results, we must ensure that none of the scaling constants used
 * in the degree-based trig functions are computed that way.  To do so, we
 * compute them from the variables degree_c_thirty etc, which are also really
 * constants, but the compiler cannot assume that.
 *
 * Other hazards we are trying to forestall with this kluge include the
 * possibility that compilers will rearrange the expressions, or compute
 * some intermediate results in registers wider than a standard double.
 *
 * In the places where we use these constants, the typical pattern is like
 *		volatile float8 sin_x = sin(x * RADIANS_PER_DEGREE);
 *		return (sin_x / sin_30);
 * where we hope to get a value of exactly 1.0 from the division when x = 30.
 * The volatile temporary variable is needed on machines with wide float
 * registers, to ensure that the result of sin(x) is rounded to double width
 * the same as the value of sin_30 has been.  Experimentation with gcc shows
 * that marking the temp variable volatile is necessary to make the store and
 * reload actually happen; hopefully the same trick works for other compilers.
 * (gcc's documentation suggests using the -ffloat-store compiler switch to
 * ensure this, but that is compiler-specific and it also pessimizes code in
 * many places where we don't care about this.)
 */
/*
 * degree_c_thirty and the rest are exported mutable statics, so the
 * compiler cannot know their values and every libm call below is made at
 * run time.  Rust has no wide float registers on any supported target; the
 * C's volatile temporaries are kept as volatile stores and loads all the
 * same.
 */
unsafe fn init_degree_constants() {
    sin_30 = sin(degree_c_thirty * RADIANS_PER_DEGREE);
    one_minus_cos_60 = 1.0 - cos(degree_c_sixty * RADIANS_PER_DEGREE);
    asin_0_5 = asin(degree_c_one_half);
    acos_0_5 = acos(degree_c_one_half);
    atan_1_0 = atan(degree_c_one);
    tan_45 = sind_q1(degree_c_forty_five) / cosd_q1(degree_c_forty_five);
    cot_45 = cosd_q1(degree_c_forty_five) / sind_q1(degree_c_forty_five);
    degree_consts_set = true;
}

/*
 * #define INIT_DEGREE_CONSTANTS() \
 * do { \
 *	if (!degree_consts_set) \
 *		init_degree_constants(); \
 * } while(0)
 */
#[inline(always)]
unsafe fn INIT_DEGREE_CONSTANTS() {
    if !degree_consts_set {
        init_degree_constants();
    }
}

/*
 *		asind_q1		- returns the inverse sine of x in degrees, for x in
 *						  the range [0, 1].  The result is an angle in the
 *						  first quadrant --- [0, 90] degrees.
 *
 *						  For the 3 special case inputs (0, 0.5 and 1), this
 *						  function will return exact values (0, 30 and 90
 *						  degrees respectively).
 */
unsafe fn asind_q1(x: c_double) -> c_double {
    /*
     * Stitch together inverse sine and cosine functions for the ranges [0,
     * 0.5] and (0.5, 1].  Each expression below is guaranteed to return
     * exactly 30 for x=0.5, so the result is a continuous monotonic function
     * over the full range.
     */
    if x <= 0.5 {
        /* volatile float8 asin_x = asin(x); */
        let mut asin_x: float8 = 0.0;
        write_volatile(&raw mut asin_x, asin(x));

        (read_volatile(&raw const asin_x) / asin_0_5) * 30.0
    } else {
        /* volatile float8 acos_x = acos(x); */
        let mut acos_x: float8 = 0.0;
        write_volatile(&raw mut acos_x, acos(x));

        90.0 - (read_volatile(&raw const acos_x) / acos_0_5) * 60.0
    }
}

/*
 *		acosd_q1		- returns the inverse cosine of x in degrees, for x in
 *						  the range [0, 1].  The result is an angle in the
 *						  first quadrant --- [0, 90] degrees.
 *
 *						  For the 3 special case inputs (0, 0.5 and 1), this
 *						  function will return exact values (0, 60 and 90
 *						  degrees respectively).
 */
unsafe fn acosd_q1(x: c_double) -> c_double {
    /*
     * Stitch together inverse sine and cosine functions for the ranges [0,
     * 0.5] and (0.5, 1].  Each expression below is guaranteed to return
     * exactly 60 for x=0.5, so the result is a continuous monotonic function
     * over the full range.
     */
    if x <= 0.5 {
        /* volatile float8 asin_x = asin(x); */
        let mut asin_x: float8 = 0.0;
        write_volatile(&raw mut asin_x, asin(x));

        90.0 - (read_volatile(&raw const asin_x) / asin_0_5) * 30.0
    } else {
        /* volatile float8 acos_x = acos(x); */
        let mut acos_x: float8 = 0.0;
        write_volatile(&raw mut acos_x, acos(x));

        (read_volatile(&raw const acos_x) / acos_0_5) * 60.0
    }
}

/*
 *		dacosd			- returns the arccos of arg1 (degrees)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dacosd(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(dacosd);
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;

    /* Per the POSIX spec, return NaN if the input is NaN */
    if isnan(arg1) != 0 {
        return Float8GetDatum(get_float8_nan());
    }

    INIT_DEGREE_CONSTANTS();

    /*
     * The principal branch of the inverse cosine function maps values in the
     * range [-1, 1] to values in the range [0, 180], so we should reject any
     * inputs outside that range and the result will always be finite.
     */
    if arg1 < -1.0 || arg1 > 1.0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("input is out of range")
        );
    }

    if arg1 >= 0.0 {
        result = acosd_q1(arg1);
    } else {
        result = 90.0 + asind_q1(-arg1);
    }

    if unlikely(isinf(result) != 0) {
        float_overflow_error();
    }

    Float8GetDatum(result)
}

/*
 *		dasind			- returns the arcsin of arg1 (degrees)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dasind(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(dasind);
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;

    /* Per the POSIX spec, return NaN if the input is NaN */
    if isnan(arg1) != 0 {
        return Float8GetDatum(get_float8_nan());
    }

    INIT_DEGREE_CONSTANTS();

    /*
     * The principal branch of the inverse sine function maps values in the
     * range [-1, 1] to values in the range [-90, 90], so we should reject any
     * inputs outside that range and the result will always be finite.
     */
    if arg1 < -1.0 || arg1 > 1.0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("input is out of range")
        );
    }

    if arg1 >= 0.0 {
        result = asind_q1(arg1);
    } else {
        result = -asind_q1(-arg1);
    }

    if unlikely(isinf(result) != 0) {
        float_overflow_error();
    }

    Float8GetDatum(result)
}

/*
 *		datand			- returns the arctan of arg1 (degrees)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn datand(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;
    /* volatile */
    let mut atan_arg1: float8 = 0.0;

    /* Per the POSIX spec, return NaN if the input is NaN */
    if isnan(arg1) != 0 {
        return Float8GetDatum(get_float8_nan());
    }

    INIT_DEGREE_CONSTANTS();

    /*
     * The principal branch of the inverse tangent function maps all inputs to
     * values in the range [-90, 90], so the result should always be finite,
     * even if the input is infinite.  Additionally, we take care to ensure
     * than when arg1 is 1, the result is exactly 45.
     */
    write_volatile(&raw mut atan_arg1, atan(arg1));
    result = (read_volatile(&raw const atan_arg1) / atan_1_0) * 45.0;

    if unlikely(isinf(result) != 0) {
        float_overflow_error();
    }

    Float8GetDatum(result)
}

/*
 *		atan2d			- returns the arctan of arg1/arg2 (degrees)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn datan2d(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);
    let result: float8;
    /* volatile */
    let mut atan2_arg1_arg2: float8 = 0.0;

    /* Per the POSIX spec, return NaN if either input is NaN */
    if isnan(arg1) != 0 || isnan(arg2) != 0 {
        return Float8GetDatum(get_float8_nan());
    }

    INIT_DEGREE_CONSTANTS();

    /*
     * atan2d maps all inputs to values in the range [-180, 180], so the
     * result should always be finite, even if the inputs are infinite.
     *
     * Note: this coding assumes that atan(1.0) is a suitable scaling constant
     * to get an exact result from atan2().  This might well fail on us at
     * some point, requiring us to decide exactly what inputs we think we're
     * going to guarantee an exact result for.
     */
    write_volatile(&raw mut atan2_arg1_arg2, atan2(arg1, arg2));
    result = (read_volatile(&raw const atan2_arg1_arg2) / atan_1_0) * 45.0;

    if unlikely(isinf(result) != 0) {
        float_overflow_error();
    }

    Float8GetDatum(result)
}

/*
 *		sind_0_to_30	- returns the sine of an angle that lies between 0 and
 *						  30 degrees.  This will return exactly 0 when x is 0,
 *						  and exactly 0.5 when x is 30 degrees.
 */
unsafe fn sind_0_to_30(x: c_double) -> c_double {
    /* volatile float8 sin_x = sin(x * RADIANS_PER_DEGREE); */
    let mut sin_x: float8 = 0.0;
    write_volatile(&raw mut sin_x, sin(x * RADIANS_PER_DEGREE));

    (read_volatile(&raw const sin_x) / sin_30) / 2.0
}

/*
 *		cosd_0_to_60	- returns the cosine of an angle that lies between 0
 *						  and 60 degrees.  This will return exactly 1 when x
 *						  is 0, and exactly 0.5 when x is 60 degrees.
 */
unsafe fn cosd_0_to_60(x: c_double) -> c_double {
    /* volatile float8 one_minus_cos_x = 1.0 - cos(x * RADIANS_PER_DEGREE); */
    let mut one_minus_cos_x: float8 = 0.0;
    write_volatile(&raw mut one_minus_cos_x, 1.0 - cos(x * RADIANS_PER_DEGREE));

    1.0 - (read_volatile(&raw const one_minus_cos_x) / one_minus_cos_60) / 2.0
}

/*
 *		sind_q1			- returns the sine of an angle in the first quadrant
 *						  (0 to 90 degrees).
 */
unsafe fn sind_q1(x: c_double) -> c_double {
    /*
     * Stitch together the sine and cosine functions for the ranges [0, 30]
     * and (30, 90].  These guarantee to return exact answers at their
     * endpoints, so the overall result is a continuous monotonic function
     * that gives exact results when x = 0, 30 and 90 degrees.
     */
    if x <= 30.0 {
        sind_0_to_30(x)
    } else {
        cosd_0_to_60(90.0 - x)
    }
}

/*
 *		cosd_q1			- returns the cosine of an angle in the first quadrant
 *						  (0 to 90 degrees).
 */
unsafe fn cosd_q1(x: c_double) -> c_double {
    /*
     * Stitch together the sine and cosine functions for the ranges [0, 60]
     * and (60, 90].  These guarantee to return exact answers at their
     * endpoints, so the overall result is a continuous monotonic function
     * that gives exact results when x = 0, 60 and 90 degrees.
     */
    if x <= 60.0 {
        cosd_0_to_60(x)
    } else {
        sind_0_to_30(90.0 - x)
    }
}

/*
 *		dcosd			- returns the cosine of arg1 (degrees)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dcosd(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(dcosd);
    let mut arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;
    let mut sign: c_int = 1;

    /*
     * Per the POSIX spec, return NaN if the input is NaN and throw an error
     * if the input is infinite.
     */
    if isnan(arg1) != 0 {
        return Float8GetDatum(get_float8_nan());
    }

    if isinf(arg1) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("input is out of range")
        );
    }

    INIT_DEGREE_CONSTANTS();

    /* Reduce the range of the input to [0,90] degrees */
    arg1 = fmod(arg1, 360.0);

    if arg1 < 0.0 {
        /* cosd(-x) = cosd(x) */
        arg1 = -arg1;
    }

    if arg1 > 180.0 {
        /* cosd(360-x) = cosd(x) */
        arg1 = 360.0 - arg1;
    }

    if arg1 > 90.0 {
        /* cosd(180-x) = -cosd(x) */
        arg1 = 180.0 - arg1;
        sign = -sign;
    }

    /* the int sign converts to double */
    result = sign as c_double * cosd_q1(arg1);

    if unlikely(isinf(result) != 0) {
        float_overflow_error();
    }

    Float8GetDatum(result)
}

/*
 *		dcotd			- returns the cotangent of arg1 (degrees)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dcotd(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(dcotd);
    let mut arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let mut result: float8;
    /* volatile */
    let mut cot_arg1: float8 = 0.0;
    let mut sign: c_int = 1;

    /*
     * Per the POSIX spec, return NaN if the input is NaN and throw an error
     * if the input is infinite.
     */
    if isnan(arg1) != 0 {
        return Float8GetDatum(get_float8_nan());
    }

    if isinf(arg1) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("input is out of range")
        );
    }

    INIT_DEGREE_CONSTANTS();

    /* Reduce the range of the input to [0,90] degrees */
    arg1 = fmod(arg1, 360.0);

    if arg1 < 0.0 {
        /* cotd(-x) = -cotd(x) */
        arg1 = -arg1;
        sign = -sign;
    }

    if arg1 > 180.0 {
        /* cotd(360-x) = -cotd(x) */
        arg1 = 360.0 - arg1;
        sign = -sign;
    }

    if arg1 > 90.0 {
        /* cotd(180-x) = -cotd(x) */
        arg1 = 180.0 - arg1;
        sign = -sign;
    }

    write_volatile(&raw mut cot_arg1, cosd_q1(arg1) / sind_q1(arg1));
    /* the int sign converts to double */
    result = sign as c_double * (read_volatile(&raw const cot_arg1) / cot_45);

    /*
     * On some machines we get cotd(270) = minus zero, but this isn't always
     * true.  For portability, and because the user constituency for this
     * function probably doesn't want minus zero, force it to plain zero.
     */
    if result == 0.0 {
        result = 0.0;
    }

    /* Not checking for overflow because cotd(0) == Inf */

    Float8GetDatum(result)
}

/*
 *		dsind			- returns the sine of arg1 (degrees)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsind(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(dsind);
    let mut arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;
    let mut sign: c_int = 1;

    /*
     * Per the POSIX spec, return NaN if the input is NaN and throw an error
     * if the input is infinite.
     */
    if isnan(arg1) != 0 {
        return Float8GetDatum(get_float8_nan());
    }

    if isinf(arg1) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("input is out of range")
        );
    }

    INIT_DEGREE_CONSTANTS();

    /* Reduce the range of the input to [0,90] degrees */
    arg1 = fmod(arg1, 360.0);

    if arg1 < 0.0 {
        /* sind(-x) = -sind(x) */
        arg1 = -arg1;
        sign = -sign;
    }

    if arg1 > 180.0 {
        /* sind(360-x) = -sind(x) */
        arg1 = 360.0 - arg1;
        sign = -sign;
    }

    if arg1 > 90.0 {
        /* sind(180-x) = sind(x) */
        arg1 = 180.0 - arg1;
    }

    /* the int sign converts to double */
    result = sign as c_double * sind_q1(arg1);

    if unlikely(isinf(result) != 0) {
        float_overflow_error();
    }

    Float8GetDatum(result)
}

/*
 *		dtand			- returns the tangent of arg1 (degrees)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dtand(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(dtand);
    let mut arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let mut result: float8;
    /* volatile */
    let mut tan_arg1: float8 = 0.0;
    let mut sign: c_int = 1;

    /*
     * Per the POSIX spec, return NaN if the input is NaN and throw an error
     * if the input is infinite.
     */
    if isnan(arg1) != 0 {
        return Float8GetDatum(get_float8_nan());
    }

    if isinf(arg1) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("input is out of range")
        );
    }

    INIT_DEGREE_CONSTANTS();

    /* Reduce the range of the input to [0,90] degrees */
    arg1 = fmod(arg1, 360.0);

    if arg1 < 0.0 {
        /* tand(-x) = -tand(x) */
        arg1 = -arg1;
        sign = -sign;
    }

    if arg1 > 180.0 {
        /* tand(360-x) = -tand(x) */
        arg1 = 360.0 - arg1;
        sign = -sign;
    }

    if arg1 > 90.0 {
        /* tand(180-x) = -tand(x) */
        arg1 = 180.0 - arg1;
        sign = -sign;
    }

    write_volatile(&raw mut tan_arg1, sind_q1(arg1) / cosd_q1(arg1));
    /* the int sign converts to double */
    result = sign as c_double * (read_volatile(&raw const tan_arg1) / tan_45);

    /*
     * On some machines we get tand(180) = minus zero, but this isn't always
     * true.  For portability, and because the user constituency for this
     * function probably doesn't want minus zero, force it to plain zero.
     */
    if result == 0.0 {
        result = 0.0;
    }

    /* Not checking for overflow because tand(90) == Inf */

    Float8GetDatum(result)
}

/*
 *		degrees		- returns degrees converted from radians
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn degrees(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);

    Float8GetDatum(float8_div(arg1, RADIANS_PER_DEGREE))
}

/*
 *		dpi				- returns the constant PI
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn dpi(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(M_PI)
}

/*
 *		radians		- returns radians converted from degrees
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn radians(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);

    Float8GetDatum(float8_mul(arg1, RADIANS_PER_DEGREE))
}

/* ========== HYPERBOLIC FUNCTIONS ========== */

/*
 *		dsinh			- returns the hyperbolic sine of arg1
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsinh(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let mut result: float8;

    *errno() = 0;
    result = sinh(arg1);

    /*
     * if an ERANGE error occurs, it means there is an overflow.  For sinh,
     * the result should be either -infinity or infinity, depending on the
     * sign of arg1.
     */
    if *errno() == ERANGE {
        /* the int 0 converts to double */
        if arg1 < 0.0 {
            result = -get_float8_infinity();
        } else {
            result = get_float8_infinity();
        }
    }

    Float8GetDatum(result)
}

/*
 *		dcosh			- returns the hyperbolic cosine of arg1
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dcosh(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let mut result: float8;

    *errno() = 0;
    result = cosh(arg1);

    /*
     * if an ERANGE error occurs, it means there is an overflow.  As cosh is
     * always positive, it always means the result is positive infinity.
     */
    if *errno() == ERANGE {
        result = get_float8_infinity();
    }

    if unlikely(result == 0.0) {
        float_underflow_error();
    }

    Float8GetDatum(result)
}

/*
 *		dtanh			- returns the hyperbolic tangent of arg1
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dtanh(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;

    /*
     * For tanh, we don't need an errno check because it never overflows.
     */
    result = tanh(arg1);

    if unlikely(isinf(result) != 0) {
        float_overflow_error();
    }

    Float8GetDatum(result)
}

/*
 *		dasinh			- returns the inverse hyperbolic sine of arg1
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dasinh(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;

    /*
     * For asinh, we don't need an errno check because it never overflows.
     */
    result = asinh(arg1);

    Float8GetDatum(result)
}

/*
 *		dacosh			- returns the inverse hyperbolic cosine of arg1
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dacosh(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(dacosh);
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;

    /*
     * acosh is only defined for inputs >= 1.0.  By checking this ourselves,
     * we need not worry about checking for an EDOM error, which is a good
     * thing because some implementations will report that for NaN. Otherwise,
     * no error is possible.
     */
    if arg1 < 1.0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("input is out of range")
        );
    }

    result = acosh(arg1);

    Float8GetDatum(result)
}

/*
 *		datanh			- returns the inverse hyperbolic tangent of arg1
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn datanh(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(datanh);
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;

    /*
     * atanh is only defined for inputs between -1 and 1.  By checking this
     * ourselves, we need not worry about checking for an EDOM error, which is
     * a good thing because some implementations will report that for NaN.
     */
    if arg1 < -1.0 || arg1 > 1.0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("input is out of range")
        );
    }

    /*
     * Also handle the infinity cases ourselves; this is helpful because old
     * glibc versions may produce the wrong errno for this.  All other inputs
     * cannot produce an error.
     */
    if arg1 == -1.0 {
        result = -get_float8_infinity();
    } else if arg1 == 1.0 {
        result = get_float8_infinity();
    } else {
        result = atanh(arg1);
    }

    Float8GetDatum(result)
}

/* ========== ERROR FUNCTIONS ========== */

/*
 *		derf			- returns the error function: erf(arg1)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn derf(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;

    /*
     * For erf, we don't need an errno check because it never overflows.
     */
    result = erf(arg1);

    if unlikely(isinf(result) != 0) {
        float_overflow_error();
    }

    Float8GetDatum(result)
}

/*
 *		derfc			- returns the complementary error function: 1 - erf(arg1)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn derfc(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;

    /*
     * For erfc, we don't need an errno check because it never overflows.
     */
    result = erfc(arg1);

    if unlikely(isinf(result) != 0) {
        float_overflow_error();
    }

    Float8GetDatum(result)
}

/* ========== GAMMA FUNCTIONS ========== */

/*
 *		dgamma			- returns the gamma function of arg1
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dgamma(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;

    /*
     * Handle NaN and Inf cases explicitly.  This simplifies the overflow
     * checks on platforms that do not set errno.
     */
    if isnan(arg1) != 0 {
        result = arg1;
    } else if isinf(arg1) != 0 {
        /* Per POSIX, an input of -Inf causes a domain error */
        /* the int 0 converts to double */
        if arg1 < 0.0 {
            float_overflow_error();
            result = get_float8_nan(); /* keep compiler quiet */
        } else {
            result = arg1;
        }
    } else {
        /*
         * Note: the POSIX/C99 gamma function is called "tgamma", not "gamma".
         *
         * On some platforms, tgamma() will not set errno but just return Inf,
         * NaN, or zero to report overflow/underflow; therefore, test those
         * cases explicitly (note that, like the exponential function, the
         * gamma function has no zeros).
         */
        *errno() = 0;
        result = tgamma(arg1);

        if *errno() != 0 || isinf(result) != 0 || isnan(result) != 0 {
            if result != 0.0 {
                float_overflow_error();
            } else {
                float_underflow_error();
            }
        } else if result == 0.0 {
            float_underflow_error();
        }
    }

    Float8GetDatum(result)
}

/*
 *		dlgamma			- natural logarithm of absolute value of gamma of arg1
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dlgamma(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let result: float8;

    /* On some versions of AIX, lgamma(NaN) fails with ERANGE */
    /*
     * #if defined(_AIX): AIX is not a platform Rust or this port supports,
     * so the test is not compiled, as on every other platform.
     */

    /*
     * Note: lgamma may not be thread-safe because it may write to a global
     * variable signgam, which may not be thread-local. However, this doesn't
     * matter to us, since we don't use signgam.
     */
    *errno() = 0;
    result = lgamma(arg1);

    /*
     * If an ERANGE error occurs, it means there was an overflow or a pole
     * error (which happens for zero and negative integer inputs).
     *
     * On some platforms, lgamma() will not set errno but just return infinity
     * to report overflow, but it should never underflow.
     */
    if *errno() == ERANGE || (isinf(result) != 0 && isinf(arg1) == 0) {
        float_overflow_error();
    }

    Float8GetDatum(result)
}

/*
 *		=========================
 *		FLOAT AGGREGATE OPERATORS
 *		=========================
 *
 *		float8_accum		- accumulate for AVG(), variance aggregates, etc.
 *		float4_accum		- same, but input data is float4
 *		float8_avg			- produce final result for float AVG()
 *		float8_var_samp		- produce final result for float VAR_SAMP()
 *		float8_var_pop		- produce final result for float VAR_POP()
 *		float8_stddev_samp	- produce final result for float STDDEV_SAMP()
 *		float8_stddev_pop	- produce final result for float STDDEV_POP()
 *
 * The naive schoolbook implementation of these aggregates works by
 * accumulating sum(X) and sum(X^2).  However, this approach suffers from
 * large rounding errors in the final computation of quantities like the
 * population variance (N*sum(X^2) - sum(X)^2) / N^2, since each of the
 * intermediate terms is potentially very large, while the difference is often
 * quite small.
 *
 * Instead we use the Youngs-Cramer algorithm [1] which works by accumulating
 * Sx=sum(X) and Sxx=sum((X-Sx/N)^2), using a numerically stable algorithm to
 * incrementally update those quantities.  The final computations of each of
 * the aggregate values is then trivial and gives more accurate results (for
 * example, the population variance is just Sxx/N).  This algorithm is also
 * fairly easy to generalize to allow parallel execution without loss of
 * precision (see, for example, [2]).  For more details, and a comparison of
 * this with other algorithms, see [3].
 *
 * The transition datatype for all these aggregates is a 3-element array
 * of float8, holding the values N, Sx, Sxx in that order.
 *
 * Note that we represent N as a float to avoid having to build a special
 * datatype.  Given a reasonable floating-point implementation, there should
 * be no accuracy loss unless N exceeds 2 ^ 52 or so (by which time the
 * user will have doubtless lost interest anyway...)
 *
 * [1] Some Results Relevant to Choice of Sum and Sum-of-Product Algorithms,
 * E. A. Youngs and E. M. Cramer, Technometrics Vol 13, No 3, August 1971.
 *
 * [2] Updating Formulae and a Pairwise Algorithm for Computing Sample
 * Variances, T. F. Chan, G. H. Golub & R. J. LeVeque, COMPSTAT 1982.
 *
 * [3] Numerically Stable Parallel Computation of (Co-)Variance, Erich
 * Schubert and Michael Gertz, Proceedings of the 30th International
 * Conference on Scientific and Statistical Database Management, 2018.
 */

unsafe fn check_float8_array(
    transarray: *mut ArrayType,
    caller: *const c_char,
    n: c_int,
) -> *mut float8 {
    pg_func!(check_float8_array);
    /*
     * We expect the input to be an N-element float array; verify that. We
     * don't need to use deconstruct_array() since the array data is just
     * going to look like a C array of N float8 values.
     */
    if ARR_NDIM(transarray) != 1
        || *ARR_DIMS(transarray).add(0) != n
        || ARR_HASNULL(transarray)
        || ARR_ELEMTYPE(transarray) != FLOAT8OID as Oid
    {
        elog!(ERROR, "%s: expected %d-element float8 array", caller, n);
    }
    ARR_DATA_PTR(transarray) as *mut float8
}

/*
 * float8_combine
 *
 * An aggregate combine function used to combine two 3 fields
 * aggregate transition data into a single transition data.
 * This function is used only in two stage aggregation and
 * shouldn't be called outside aggregate context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8_combine(fcinfo: FunctionCallInfo) -> Datum {
    let transarray1: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let transarray2: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 1);
    let transvalues1: *mut float8;
    let transvalues2: *mut float8;
    let N1: float8;
    let Sx1: float8;
    let Sxx1: float8;
    let N2: float8;
    let Sx2: float8;
    let Sxx2: float8;
    let tmp: float8;
    let N: float8;
    let Sx: float8;
    let Sxx: float8;

    transvalues1 = check_float8_array(transarray1, c"float8_combine".as_ptr(), 3);
    transvalues2 = check_float8_array(transarray2, c"float8_combine".as_ptr(), 3);

    N1 = *transvalues1.add(0);
    Sx1 = *transvalues1.add(1);
    Sxx1 = *transvalues1.add(2);

    N2 = *transvalues2.add(0);
    Sx2 = *transvalues2.add(1);
    Sxx2 = *transvalues2.add(2);

    /*--------------------
     * The transition values combine using a generalization of the
     * Youngs-Cramer algorithm as follows:
     *
     *	N = N1 + N2
     *	Sx = Sx1 + Sx2
     *	Sxx = Sxx1 + Sxx2 + N1 * N2 * (Sx1/N1 - Sx2/N2)^2 / N;
     *
     * It's worth handling the special cases N1 = 0 and N2 = 0 separately
     * since those cases are trivial, and we then don't need to worry about
     * division-by-zero errors in the general case.
     *--------------------
     */
    if N1 == 0.0 {
        N = N2;
        Sx = Sx2;
        Sxx = Sxx2;
    } else if N2 == 0.0 {
        N = N1;
        Sx = Sx1;
        Sxx = Sxx1;
    } else {
        N = N1 + N2;
        Sx = float8_pl(Sx1, Sx2);
        tmp = Sx1 / N1 - Sx2 / N2;
        Sxx = Sxx1 + Sxx2 + N1 * N2 * tmp * tmp / N;
        if unlikely(isinf(Sxx) != 0) && isinf(Sxx1) == 0 && isinf(Sxx2) == 0 {
            float_overflow_error();
        }
    }

    /*
     * If we're invoked as an aggregate, we can cheat and modify our first
     * parameter in-place to reduce palloc overhead. Otherwise we construct a
     * new array with the updated transition data and return it.
     */
    if AggCheckCallContext(fcinfo, null_mut()) != 0 {
        *transvalues1.add(0) = N;
        *transvalues1.add(1) = Sx;
        *transvalues1.add(2) = Sxx;

        PointerGetDatum(transarray1)
    } else {
        let mut transdatums: [Datum; 3] = [0; 3];
        let result: *mut ArrayType;

        transdatums[0] = Float8GetDatumFast(N);
        transdatums[1] = Float8GetDatumFast(Sx);
        transdatums[2] = Float8GetDatumFast(Sxx);

        result = construct_array_builtin(transdatums.as_mut_ptr(), 3, FLOAT8OID as Oid);

        PointerGetDatum(result)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8_accum(fcinfo: FunctionCallInfo) -> Datum {
    let transarray: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let newval: float8 = PG_GETARG_FLOAT8(fcinfo, 1);
    let transvalues: *mut float8;
    let mut N: float8;
    let mut Sx: float8;
    let mut Sxx: float8;
    let tmp: float8;

    transvalues = check_float8_array(transarray, c"float8_accum".as_ptr(), 3);
    N = *transvalues.add(0);
    Sx = *transvalues.add(1);
    Sxx = *transvalues.add(2);

    /*
     * Use the Youngs-Cramer algorithm to incorporate the new value into the
     * transition values.
     */
    N += 1.0;
    Sx += newval;
    if *transvalues.add(0) > 0.0 {
        tmp = newval * N - Sx;
        Sxx += tmp * tmp / (N * *transvalues.add(0));

        /*
         * Overflow check.  We only report an overflow error when finite
         * inputs lead to infinite results.  Note also that Sxx should be NaN
         * if any of the inputs are infinite, so we intentionally prevent Sxx
         * from becoming infinite.
         */
        if isinf(Sx) != 0 || isinf(Sxx) != 0 {
            if isinf(*transvalues.add(1)) == 0 && isinf(newval) == 0 {
                float_overflow_error();
            }

            Sxx = get_float8_nan();
        }
    } else {
        /*
         * At the first input, we normally can leave Sxx as 0.  However, if
         * the first input is Inf or NaN, we'd better force Sxx to NaN;
         * otherwise we will falsely report variance zero when there are no
         * more inputs.
         */
        if isnan(newval) != 0 || isinf(newval) != 0 {
            Sxx = get_float8_nan();
        }
    }

    /*
     * If we're invoked as an aggregate, we can cheat and modify our first
     * parameter in-place to reduce palloc overhead. Otherwise we construct a
     * new array with the updated transition data and return it.
     */
    if AggCheckCallContext(fcinfo, null_mut()) != 0 {
        *transvalues.add(0) = N;
        *transvalues.add(1) = Sx;
        *transvalues.add(2) = Sxx;

        PointerGetDatum(transarray)
    } else {
        let mut transdatums: [Datum; 3] = [0; 3];
        let result: *mut ArrayType;

        transdatums[0] = Float8GetDatumFast(N);
        transdatums[1] = Float8GetDatumFast(Sx);
        transdatums[2] = Float8GetDatumFast(Sxx);

        result = construct_array_builtin(transdatums.as_mut_ptr(), 3, FLOAT8OID as Oid);

        PointerGetDatum(result)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float4_accum(fcinfo: FunctionCallInfo) -> Datum {
    let transarray: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);

    /* do computations as float8 */
    let newval: float8 = PG_GETARG_FLOAT4(fcinfo, 1) as float8;
    let transvalues: *mut float8;
    let mut N: float8;
    let mut Sx: float8;
    let mut Sxx: float8;
    let tmp: float8;

    transvalues = check_float8_array(transarray, c"float4_accum".as_ptr(), 3);
    N = *transvalues.add(0);
    Sx = *transvalues.add(1);
    Sxx = *transvalues.add(2);

    /*
     * Use the Youngs-Cramer algorithm to incorporate the new value into the
     * transition values.
     */
    N += 1.0;
    Sx += newval;
    if *transvalues.add(0) > 0.0 {
        tmp = newval * N - Sx;
        Sxx += tmp * tmp / (N * *transvalues.add(0));

        /*
         * Overflow check.  We only report an overflow error when finite
         * inputs lead to infinite results.  Note also that Sxx should be NaN
         * if any of the inputs are infinite, so we intentionally prevent Sxx
         * from becoming infinite.
         */
        if isinf(Sx) != 0 || isinf(Sxx) != 0 {
            if isinf(*transvalues.add(1)) == 0 && isinf(newval) == 0 {
                float_overflow_error();
            }

            Sxx = get_float8_nan();
        }
    } else {
        /*
         * At the first input, we normally can leave Sxx as 0.  However, if
         * the first input is Inf or NaN, we'd better force Sxx to NaN;
         * otherwise we will falsely report variance zero when there are no
         * more inputs.
         */
        if isnan(newval) != 0 || isinf(newval) != 0 {
            Sxx = get_float8_nan();
        }
    }

    /*
     * If we're invoked as an aggregate, we can cheat and modify our first
     * parameter in-place to reduce palloc overhead. Otherwise we construct a
     * new array with the updated transition data and return it.
     */
    if AggCheckCallContext(fcinfo, null_mut()) != 0 {
        *transvalues.add(0) = N;
        *transvalues.add(1) = Sx;
        *transvalues.add(2) = Sxx;

        PointerGetDatum(transarray)
    } else {
        let mut transdatums: [Datum; 3] = [0; 3];
        let result: *mut ArrayType;

        transdatums[0] = Float8GetDatumFast(N);
        transdatums[1] = Float8GetDatumFast(Sx);
        transdatums[2] = Float8GetDatumFast(Sxx);

        result = construct_array_builtin(transdatums.as_mut_ptr(), 3, FLOAT8OID as Oid);

        PointerGetDatum(result)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8_avg(fcinfo: FunctionCallInfo) -> Datum {
    let transarray: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let transvalues: *mut float8;
    let N: float8;
    let Sx: float8;

    transvalues = check_float8_array(transarray, c"float8_avg".as_ptr(), 3);
    N = *transvalues.add(0);
    Sx = *transvalues.add(1);
    /* ignore Sxx */

    /* SQL defines AVG of no values to be NULL */
    if N == 0.0 {
        PG_RETURN_NULL!(fcinfo);
    }

    Float8GetDatum(Sx / N)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8_var_pop(fcinfo: FunctionCallInfo) -> Datum {
    let transarray: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let transvalues: *mut float8;
    let N: float8;
    let Sxx: float8;

    transvalues = check_float8_array(transarray, c"float8_var_pop".as_ptr(), 3);
    N = *transvalues.add(0);
    /* ignore Sx */
    Sxx = *transvalues.add(2);

    /* Population variance is undefined when N is 0, so return NULL */
    if N == 0.0 {
        PG_RETURN_NULL!(fcinfo);
    }

    /* Note that Sxx is guaranteed to be non-negative */

    Float8GetDatum(Sxx / N)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8_var_samp(fcinfo: FunctionCallInfo) -> Datum {
    let transarray: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let transvalues: *mut float8;
    let N: float8;
    let Sxx: float8;

    transvalues = check_float8_array(transarray, c"float8_var_samp".as_ptr(), 3);
    N = *transvalues.add(0);
    /* ignore Sx */
    Sxx = *transvalues.add(2);

    /* Sample variance is undefined when N is 0 or 1, so return NULL */
    if N <= 1.0 {
        PG_RETURN_NULL!(fcinfo);
    }

    /* Note that Sxx is guaranteed to be non-negative */

    Float8GetDatum(Sxx / (N - 1.0))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8_stddev_pop(fcinfo: FunctionCallInfo) -> Datum {
    let transarray: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let transvalues: *mut float8;
    let N: float8;
    let Sxx: float8;

    transvalues = check_float8_array(transarray, c"float8_stddev_pop".as_ptr(), 3);
    N = *transvalues.add(0);
    /* ignore Sx */
    Sxx = *transvalues.add(2);

    /* Population stddev is undefined when N is 0, so return NULL */
    if N == 0.0 {
        PG_RETURN_NULL!(fcinfo);
    }

    /* Note that Sxx is guaranteed to be non-negative */

    Float8GetDatum(sqrt(Sxx / N))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8_stddev_samp(fcinfo: FunctionCallInfo) -> Datum {
    let transarray: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let transvalues: *mut float8;
    let N: float8;
    let Sxx: float8;

    transvalues = check_float8_array(transarray, c"float8_stddev_samp".as_ptr(), 3);
    N = *transvalues.add(0);
    /* ignore Sx */
    Sxx = *transvalues.add(2);

    /* Sample stddev is undefined when N is 0 or 1, so return NULL */
    if N <= 1.0 {
        PG_RETURN_NULL!(fcinfo);
    }

    /* Note that Sxx is guaranteed to be non-negative */

    Float8GetDatum(sqrt(Sxx / (N - 1.0)))
}

/*
 *		=========================
 *		SQL2003 BINARY AGGREGATES
 *		=========================
 *
 * As with the preceding aggregates, we use the Youngs-Cramer algorithm to
 * reduce rounding errors in the aggregate final functions.
 *
 * The transition datatype for all these aggregates is an 8-element array of
 * float8, holding the values N, Sx=sum(X), Sxx=sum((X-Sx/N)^2), Sy=sum(Y),
 * Syy=sum((Y-Sy/N)^2), Sxy=sum((X-Sx/N)*(Y-Sy/N)), commonX, and commonY
 * in that order.
 *
 * commonX is defined as the common X value if all the X values were the same,
 * else NaN; likewise for commonY.  This is useful for deciding whether corr()
 * and related functions should return NULL.  This representation cannot
 * distinguish the-values-were-all-NaN from the-values-were-not-all-the-same,
 * but that's okay because for this purpose we use the IEEE float arithmetic
 * principle that two NaNs are never equal.  The SQL standard doesn't mention
 * NaNs, but it says that NULL is to be returned when N*sum(X*X) equals
 * sum(X)*sum(X) (etc), and that shouldn't be considered true for NaNs.
 * Testing this as written in the spec would be highly subject to roundoff
 * error, so instead we directly track whether all the inputs are equal.
 *
 * Note that Y is the first argument to all these aggregates!
 *
 * It might seem attractive to optimize this by having multiple accumulator
 * functions that only calculate the sums actually needed.  But on most
 * modern machines, a couple of extra floating-point multiplies will be
 * insignificant compared to the other per-tuple overhead, so I've chosen
 * to minimize code space instead.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8_regr_accum(fcinfo: FunctionCallInfo) -> Datum {
    let transarray: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let newvalY: float8 = PG_GETARG_FLOAT8(fcinfo, 1);
    let newvalX: float8 = PG_GETARG_FLOAT8(fcinfo, 2);
    let transvalues: *mut float8;
    let mut N: float8;
    let mut Sx: float8;
    let mut Sxx: float8;
    let mut Sy: float8;
    let mut Syy: float8;
    let mut Sxy: float8;
    let mut commonX: float8;
    let mut commonY: float8;
    let tmpX: float8;
    let tmpY: float8;
    let scale: float8;

    transvalues = check_float8_array(transarray, c"float8_regr_accum".as_ptr(), 8);
    N = *transvalues.add(0);
    Sx = *transvalues.add(1);
    Sxx = *transvalues.add(2);
    Sy = *transvalues.add(3);
    Syy = *transvalues.add(4);
    Sxy = *transvalues.add(5);
    commonX = *transvalues.add(6);
    commonY = *transvalues.add(7);

    /*
     * Use the Youngs-Cramer algorithm to incorporate the new values into the
     * transition values.
     */
    N += 1.0;
    Sx += newvalX;
    Sy += newvalY;
    if *transvalues.add(0) > 0.0 {
        /*
         * Check to see if we have seen distinct inputs.  We can use a test
         * that's a bit cheaper than float8_ne() because if commonX is already
         * NaN, it does not matter whether the != test returns true or not.
         */
        if newvalX != commonX || isnan(newvalX) != 0 {
            commonX = get_float8_nan();
        }
        if newvalY != commonY || isnan(newvalY) != 0 {
            commonY = get_float8_nan();
        }

        tmpX = newvalX * N - Sx;
        tmpY = newvalY * N - Sy;
        scale = 1.0 / (N * *transvalues.add(0));

        /*
         * If we have not seen distinct inputs, then Sxx, Syy, and/or Sxy
         * should remain zero (since Sx's exact value would be N * commonX,
         * etc).  Updating them would just create the possibility of injecting
         * roundoff error, and we need exact zero results so that the final
         * functions will return NULL in the right cases.
         */
        if isnan(commonX) != 0 {
            Sxx += tmpX * tmpX * scale;
        }
        if isnan(commonY) != 0 {
            Syy += tmpY * tmpY * scale;
        }
        if isnan(commonX) != 0 && isnan(commonY) != 0 {
            Sxy += tmpX * tmpY * scale;
        } else if isnan(newvalX) != 0
            || isinf(newvalX) != 0
            || isnan(newvalY) != 0
            || isinf(newvalY) != 0
        {
            /*
             * If one input has been constant so far, but the other one is Inf
             * or NaN this time, we must force Sxy to NaN to avoid falsely
             * reporting variance zero (compare the special case for the first
             * inputs, below).  Sxx and Syy don't have this issue.
             */
            Sxy = get_float8_nan();
        }

        /*
         * Overflow check.  We only report an overflow error when finite
         * inputs lead to infinite results.  Note also that Sxx, Syy and Sxy
         * should be NaN if any of the relevant inputs are infinite, so we
         * intentionally prevent them from becoming infinite.
         */
        if isinf(Sx) != 0 || isinf(Sxx) != 0 || isinf(Sy) != 0 || isinf(Syy) != 0 || isinf(Sxy) != 0
        {
            if ((isinf(Sx) != 0 || isinf(Sxx) != 0)
                && isinf(*transvalues.add(1)) == 0
                && isinf(newvalX) == 0)
                || ((isinf(Sy) != 0 || isinf(Syy) != 0)
                    && isinf(*transvalues.add(3)) == 0
                    && isinf(newvalY) == 0)
                || (isinf(Sxy) != 0
                    && isinf(*transvalues.add(1)) == 0
                    && isinf(newvalX) == 0
                    && isinf(*transvalues.add(3)) == 0
                    && isinf(newvalY) == 0)
            {
                float_overflow_error();
            }

            if isinf(Sxx) != 0 {
                Sxx = get_float8_nan();
            }
            if isinf(Syy) != 0 {
                Syy = get_float8_nan();
            }
            if isinf(Sxy) != 0 {
                Sxy = get_float8_nan();
            }
        }
    } else {
        /*
         * At the first input, we normally can leave Sxx et al as 0.  However,
         * if the first input is Inf or NaN, we'd better force the dependent
         * sums to NaN; otherwise we will falsely report variance zero when
         * there are no more inputs.
         */
        /* Sxx = Sxy = get_float8_nan(); assigns right to left */
        if isnan(newvalX) != 0 || isinf(newvalX) != 0 {
            Sxy = get_float8_nan();
            Sxx = Sxy;
        }
        /* Syy = Sxy = get_float8_nan(); likewise */
        if isnan(newvalY) != 0 || isinf(newvalY) != 0 {
            Sxy = get_float8_nan();
            Syy = Sxy;
        }

        commonX = newvalX;
        commonY = newvalY;
    }

    /*
     * If we're invoked as an aggregate, we can cheat and modify our first
     * parameter in-place to reduce palloc overhead. Otherwise we construct a
     * new array with the updated transition data and return it.
     */
    if AggCheckCallContext(fcinfo, null_mut()) != 0 {
        *transvalues.add(0) = N;
        *transvalues.add(1) = Sx;
        *transvalues.add(2) = Sxx;
        *transvalues.add(3) = Sy;
        *transvalues.add(4) = Syy;
        *transvalues.add(5) = Sxy;
        *transvalues.add(6) = commonX;
        *transvalues.add(7) = commonY;

        PointerGetDatum(transarray)
    } else {
        let mut transdatums: [Datum; 8] = [0; 8];
        let result: *mut ArrayType;

        transdatums[0] = Float8GetDatumFast(N);
        transdatums[1] = Float8GetDatumFast(Sx);
        transdatums[2] = Float8GetDatumFast(Sxx);
        transdatums[3] = Float8GetDatumFast(Sy);
        transdatums[4] = Float8GetDatumFast(Syy);
        transdatums[5] = Float8GetDatumFast(Sxy);
        transdatums[6] = Float8GetDatumFast(commonX);
        transdatums[7] = Float8GetDatumFast(commonY);

        result = construct_array_builtin(transdatums.as_mut_ptr(), 8, FLOAT8OID as Oid);

        PointerGetDatum(result)
    }
}

/*
 * float8_regr_combine
 *
 * An aggregate combine function used to combine two 8-fields
 * aggregate transition data into a single transition data.
 * This function is used only in two stage aggregation and
 * shouldn't be called outside aggregate context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8_regr_combine(fcinfo: FunctionCallInfo) -> Datum {
    let transarray1: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let transarray2: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 1);
    let transvalues1: *mut float8;
    let transvalues2: *mut float8;
    let N1: float8;
    let Sx1: float8;
    let Sxx1: float8;
    let Sy1: float8;
    let Syy1: float8;
    let Sxy1: float8;
    let Cx1: float8;
    let Cy1: float8;
    let N2: float8;
    let Sx2: float8;
    let Sxx2: float8;
    let Sy2: float8;
    let Syy2: float8;
    let Sxy2: float8;
    let Cx2: float8;
    let Cy2: float8;
    let tmp1: float8;
    let tmp2: float8;
    let N: float8;
    let Sx: float8;
    let mut Sxx: float8;
    let Sy: float8;
    let mut Syy: float8;
    let mut Sxy: float8;
    let Cx: float8;
    let Cy: float8;

    transvalues1 = check_float8_array(transarray1, c"float8_regr_combine".as_ptr(), 8);
    transvalues2 = check_float8_array(transarray2, c"float8_regr_combine".as_ptr(), 8);

    N1 = *transvalues1.add(0);
    Sx1 = *transvalues1.add(1);
    Sxx1 = *transvalues1.add(2);
    Sy1 = *transvalues1.add(3);
    Syy1 = *transvalues1.add(4);
    Sxy1 = *transvalues1.add(5);
    Cx1 = *transvalues1.add(6);
    Cy1 = *transvalues1.add(7);

    N2 = *transvalues2.add(0);
    Sx2 = *transvalues2.add(1);
    Sxx2 = *transvalues2.add(2);
    Sy2 = *transvalues2.add(3);
    Syy2 = *transvalues2.add(4);
    Sxy2 = *transvalues2.add(5);
    Cx2 = *transvalues2.add(6);
    Cy2 = *transvalues2.add(7);

    /*--------------------
     * The transition values combine using a generalization of the
     * Youngs-Cramer algorithm as follows:
     *
     *	N = N1 + N2
     *	Sx = Sx1 + Sx2
     *	Sxx = Sxx1 + Sxx2 + N1 * N2 * (Sx1/N1 - Sx2/N2)^2 / N
     *	Sy = Sy1 + Sy2
     *	Syy = Syy1 + Syy2 + N1 * N2 * (Sy1/N1 - Sy2/N2)^2 / N
     *	Sxy = Sxy1 + Sxy2 + N1 * N2 * (Sx1/N1 - Sx2/N2) * (Sy1/N1 - Sy2/N2) / N
     *
     * It's worth handling the special cases N1 = 0 and N2 = 0 separately
     * since those cases are trivial, and we then don't need to worry about
     * division-by-zero errors in the general case.
     *--------------------
     */
    if N1 == 0.0 {
        N = N2;
        Sx = Sx2;
        Sxx = Sxx2;
        Sy = Sy2;
        Syy = Syy2;
        Sxy = Sxy2;
        Cx = Cx2;
        Cy = Cy2;
    } else if N2 == 0.0 {
        N = N1;
        Sx = Sx1;
        Sxx = Sxx1;
        Sy = Sy1;
        Syy = Syy1;
        Sxy = Sxy1;
        Cx = Cx1;
        Cy = Cy1;
    } else {
        N = N1 + N2;
        Sx = Sx1 + Sx2;
        Sy = Sy1 + Sy2;

        /* Check to see if we have seen distinct inputs */
        if float8_eq(Cx1, Cx2) {
            Cx = Cx1;
        } else {
            Cx = get_float8_nan();
        }
        if float8_eq(Cy1, Cy2) {
            Cy = Cy1;
        } else {
            Cy = get_float8_nan();
        }

        tmp1 = Sx1 / N1 - Sx2 / N2;
        tmp2 = Sy1 / N1 - Sy2 / N2;

        /*
         * As in float8_regr_accum, if we have not seen distinct inputs for X
         * (or Y) in either state, the corresponding sums should remain
         * exactly zero: both means are then exactly Cx, and computing the
         * correction terms from the rounded sums Sx1 and Sx2 would just
         * inject roundoff error.  We need exact zero results so that the
         * final functions will return NULL in the right cases.
         */
        Sxx = Sxx1 + Sxx2;
        if isnan(Cx) != 0 {
            Sxx += N1 * N2 * tmp1 * tmp1 / N;
        }
        Syy = Syy1 + Syy2;
        if isnan(Cy) != 0 {
            Syy += N1 * N2 * tmp2 * tmp2 / N;
        }
        Sxy = Sxy1 + Sxy2;
        if isnan(Cx) != 0 && isnan(Cy) != 0 {
            Sxy += N1 * N2 * tmp1 * tmp2 / N;
        } else if isnan(Sx) != 0 || isinf(Sx) != 0 || isnan(Sy) != 0 || isinf(Sy) != 0 {
            /*
             * If one input has been constant so far, but the other one has
             * been Inf or NaN, we must force Sxy to NaN to avoid falsely
             * reporting variance zero.  (We can't see individual X/Y values
             * from here, but if any one has been Inf or NaN, the sum Sx/Sy
             * must now be Inf or NaN.)  Sxx and Syy don't have this issue.
             */
            Sxy = get_float8_nan();
        }

        /*
         * Overflow check, same logic as in float8_regr_accum.  (Some of this
         * is dead code here, but it's simpler to just make it match.)
         */
        if isinf(Sx) != 0 || isinf(Sxx) != 0 || isinf(Sy) != 0 || isinf(Syy) != 0 || isinf(Sxy) != 0
        {
            if ((isinf(Sx) != 0 || isinf(Sxx) != 0) && isinf(Sx1) == 0 && isinf(Sx2) == 0)
                || ((isinf(Sy) != 0 || isinf(Syy) != 0) && isinf(Sy1) == 0 && isinf(Sy2) == 0)
                || (isinf(Sxy) != 0
                    && isinf(Sx1) == 0
                    && isinf(Sx2) == 0
                    && isinf(Sy1) == 0
                    && isinf(Sy2) == 0)
            {
                float_overflow_error();
            }

            if isinf(Sxx) != 0 {
                Sxx = get_float8_nan();
            }
            if isinf(Syy) != 0 {
                Syy = get_float8_nan();
            }
            if isinf(Sxy) != 0 {
                Sxy = get_float8_nan();
            }
        }
    }

    /*
     * If we're invoked as an aggregate, we can cheat and modify our first
     * parameter in-place to reduce palloc overhead. Otherwise we construct a
     * new array with the updated transition data and return it.
     */
    if AggCheckCallContext(fcinfo, null_mut()) != 0 {
        *transvalues1.add(0) = N;
        *transvalues1.add(1) = Sx;
        *transvalues1.add(2) = Sxx;
        *transvalues1.add(3) = Sy;
        *transvalues1.add(4) = Syy;
        *transvalues1.add(5) = Sxy;
        *transvalues1.add(6) = Cx;
        *transvalues1.add(7) = Cy;

        PointerGetDatum(transarray1)
    } else {
        let mut transdatums: [Datum; 8] = [0; 8];
        let result: *mut ArrayType;

        transdatums[0] = Float8GetDatumFast(N);
        transdatums[1] = Float8GetDatumFast(Sx);
        transdatums[2] = Float8GetDatumFast(Sxx);
        transdatums[3] = Float8GetDatumFast(Sy);
        transdatums[4] = Float8GetDatumFast(Syy);
        transdatums[5] = Float8GetDatumFast(Sxy);
        transdatums[6] = Float8GetDatumFast(Cx);
        transdatums[7] = Float8GetDatumFast(Cy);

        result = construct_array_builtin(transdatums.as_mut_ptr(), 8, FLOAT8OID as Oid);

        PointerGetDatum(result)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8_regr_sxx(fcinfo: FunctionCallInfo) -> Datum {
    let transarray: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let transvalues: *mut float8;
    let N: float8;
    let Sxx: float8;

    transvalues = check_float8_array(transarray, c"float8_regr_sxx".as_ptr(), 8);
    N = *transvalues.add(0);
    Sxx = *transvalues.add(2);

    /* if N is 0 we should return NULL */
    if N < 1.0 {
        PG_RETURN_NULL!(fcinfo);
    }

    /* Note that Sxx is guaranteed to be non-negative */

    Float8GetDatum(Sxx)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8_regr_syy(fcinfo: FunctionCallInfo) -> Datum {
    let transarray: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let transvalues: *mut float8;
    let N: float8;
    let Syy: float8;

    transvalues = check_float8_array(transarray, c"float8_regr_syy".as_ptr(), 8);
    N = *transvalues.add(0);
    Syy = *transvalues.add(4);

    /* if N is 0 we should return NULL */
    if N < 1.0 {
        PG_RETURN_NULL!(fcinfo);
    }

    /* Note that Syy is guaranteed to be non-negative */

    Float8GetDatum(Syy)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8_regr_sxy(fcinfo: FunctionCallInfo) -> Datum {
    let transarray: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let transvalues: *mut float8;
    let N: float8;
    let Sxy: float8;

    transvalues = check_float8_array(transarray, c"float8_regr_sxy".as_ptr(), 8);
    N = *transvalues.add(0);
    Sxy = *transvalues.add(5);

    /* if N is 0 we should return NULL */
    if N < 1.0 {
        PG_RETURN_NULL!(fcinfo);
    }

    /* A negative result is valid here */

    Float8GetDatum(Sxy)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8_regr_avgx(fcinfo: FunctionCallInfo) -> Datum {
    let transarray: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let transvalues: *mut float8;
    let N: float8;
    let Sx: float8;
    let commonX: float8;

    transvalues = check_float8_array(transarray, c"float8_regr_avgx".as_ptr(), 8);
    N = *transvalues.add(0);
    Sx = *transvalues.add(1);
    commonX = *transvalues.add(6);

    /* if N is 0 we should return NULL */
    if N < 1.0 {
        PG_RETURN_NULL!(fcinfo);
    }

    /* if all inputs were the same just return that, avoiding roundoff error */
    if isnan(commonX) == 0 {
        return Float8GetDatum(commonX);
    }

    Float8GetDatum(Sx / N)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8_regr_avgy(fcinfo: FunctionCallInfo) -> Datum {
    let transarray: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let transvalues: *mut float8;
    let N: float8;
    let Sy: float8;
    let commonY: float8;

    transvalues = check_float8_array(transarray, c"float8_regr_avgy".as_ptr(), 8);
    N = *transvalues.add(0);
    Sy = *transvalues.add(3);
    commonY = *transvalues.add(7);

    /* if N is 0 we should return NULL */
    if N < 1.0 {
        PG_RETURN_NULL!(fcinfo);
    }

    /* if all inputs were the same just return that, avoiding roundoff error */
    if isnan(commonY) == 0 {
        return Float8GetDatum(commonY);
    }

    Float8GetDatum(Sy / N)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8_covar_pop(fcinfo: FunctionCallInfo) -> Datum {
    let transarray: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let transvalues: *mut float8;
    let N: float8;
    let Sxy: float8;

    transvalues = check_float8_array(transarray, c"float8_covar_pop".as_ptr(), 8);
    N = *transvalues.add(0);
    Sxy = *transvalues.add(5);

    /* if N is 0 we should return NULL */
    if N < 1.0 {
        PG_RETURN_NULL!(fcinfo);
    }

    Float8GetDatum(Sxy / N)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8_covar_samp(fcinfo: FunctionCallInfo) -> Datum {
    let transarray: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let transvalues: *mut float8;
    let N: float8;
    let Sxy: float8;

    transvalues = check_float8_array(transarray, c"float8_covar_samp".as_ptr(), 8);
    N = *transvalues.add(0);
    Sxy = *transvalues.add(5);

    /* if N is <= 1 we should return NULL */
    if N < 2.0 {
        PG_RETURN_NULL!(fcinfo);
    }

    Float8GetDatum(Sxy / (N - 1.0))
}

#[unsafe(no_mangle)]
#[allow(clippy::manual_clamp)] /* the C's two tests, which pass NaN through */
pub unsafe extern "C" fn float8_corr(fcinfo: FunctionCallInfo) -> Datum {
    let transarray: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let transvalues: *mut float8;
    let N: float8;
    let Sxx: float8;
    let Syy: float8;
    let Sxy: float8;
    let product: float8;
    let sqrtproduct: float8;
    let mut result: float8;

    transvalues = check_float8_array(transarray, c"float8_corr".as_ptr(), 8);
    N = *transvalues.add(0);
    Sxx = *transvalues.add(2);
    Syy = *transvalues.add(4);
    Sxy = *transvalues.add(5);

    /* if N is 0 we should return NULL */
    if N < 1.0 {
        PG_RETURN_NULL!(fcinfo);
    }

    /* Note that Sxx and Syy are guaranteed to be non-negative */

    /* per spec, return NULL for horizontal and vertical lines */
    /* the int constants here and below convert to double */
    if Sxx == 0.0 || Syy == 0.0 {
        PG_RETURN_NULL!(fcinfo);
    }

    /*
     * The product Sxx * Syy might underflow or overflow.  If so, we can
     * recover by computing sqrt(Sxx) * sqrt(Syy) instead of sqrt(Sxx * Syy).
     * However, the double sqrt() calculation is a bit slower and less
     * accurate, so don't do it if we don't have to.
     */
    product = Sxx * Syy;
    if product == 0.0 || isinf(product) != 0 {
        sqrtproduct = sqrt(Sxx) * sqrt(Syy);
    } else {
        sqrtproduct = sqrt(product);
    }
    result = Sxy / sqrtproduct;

    /*
     * Despite all these precautions, this formula can yield results outside
     * [-1, 1] due to roundoff error.  Clamp it to the expected range.
     */
    if result < -1.0 {
        result = -1.0;
    } else if result > 1.0 {
        result = 1.0;
    }

    Float8GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8_regr_r2(fcinfo: FunctionCallInfo) -> Datum {
    let transarray: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let transvalues: *mut float8;
    let N: float8;
    let Sxx: float8;
    let Syy: float8;
    let Sxy: float8;
    let numerator: float8;
    let denominator: float8;
    let sqrtdenominator: float8;
    let sqrtresult: float8;
    let mut result: float8;

    transvalues = check_float8_array(transarray, c"float8_regr_r2".as_ptr(), 8);
    N = *transvalues.add(0);
    Sxx = *transvalues.add(2);
    Syy = *transvalues.add(4);
    Sxy = *transvalues.add(5);

    /* if N is 0 we should return NULL */
    if N < 1.0 {
        PG_RETURN_NULL!(fcinfo);
    }

    /* Note that Sxx and Syy are guaranteed to be non-negative */

    /* per spec, return NULL for a vertical line */
    /* the int constants here and below convert to double */
    if Sxx == 0.0 {
        PG_RETURN_NULL!(fcinfo);
    }

    /* per spec, return 1.0 for a horizontal line */
    if Syy == 0.0 {
        return Float8GetDatum(1.0);
    }

    /*
     * The products Sxy * Sxy and/or Sxx * Syy might underflow or overflow. If
     * so, we can recover by computing Sxy / (sqrt(Sxx) * sqrt(Syy)) and
     * squaring it instead.  However, the double sqrt() calculation is a bit
     * slower and less accurate, so don't do it if we don't have to.
     */
    numerator = Sxy * Sxy;
    denominator = Sxx * Syy;
    if numerator == 0.0 || isinf(numerator) != 0 || denominator == 0.0 || isinf(denominator) != 0 {
        sqrtdenominator = sqrt(Sxx) * sqrt(Syy);
        sqrtresult = Sxy / sqrtdenominator;
        result = sqrtresult * sqrtresult;
    } else {
        result = numerator / denominator;
    }

    /*
     * Despite all these precautions, this formula can yield results outside
     * [0, 1] due to roundoff error.  Clamp it to the expected range.
     *
     * Note that result is guaranteed to be non-negative because Sxx and Syy
     * are non-negative, so we only need to clamp the upper end of the range.
     */
    if result > 1.0 {
        result = 1.0;
    }

    Float8GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8_regr_slope(fcinfo: FunctionCallInfo) -> Datum {
    let transarray: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let transvalues: *mut float8;
    let N: float8;
    let Sxx: float8;
    let Sxy: float8;

    transvalues = check_float8_array(transarray, c"float8_regr_slope".as_ptr(), 8);
    N = *transvalues.add(0);
    Sxx = *transvalues.add(2);
    Sxy = *transvalues.add(5);

    /* if N is 0 we should return NULL */
    if N < 1.0 {
        PG_RETURN_NULL!(fcinfo);
    }

    /* Note that Sxx is guaranteed to be non-negative */

    /* per spec, return NULL for a vertical line */
    /* the int 0 converts to double */
    if Sxx == 0.0 {
        PG_RETURN_NULL!(fcinfo);
    }

    Float8GetDatum(Sxy / Sxx)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8_regr_intercept(fcinfo: FunctionCallInfo) -> Datum {
    let transarray: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let transvalues: *mut float8;
    let N: float8;
    let Sx: float8;
    let Sxx: float8;
    let Sy: float8;
    let Sxy: float8;
    let mut dy: float8;

    transvalues = check_float8_array(transarray, c"float8_regr_intercept".as_ptr(), 8);
    N = *transvalues.add(0);
    Sx = *transvalues.add(1);
    Sxx = *transvalues.add(2);
    Sy = *transvalues.add(3);
    Sxy = *transvalues.add(5);

    /* if N is 0 we should return NULL */
    if N < 1.0 {
        PG_RETURN_NULL!(fcinfo);
    }

    /* Note that Sxx is guaranteed to be non-negative */

    /* per spec, return NULL for a vertical line */
    /* the int 0 converts to double, here and below */
    if Sxx == 0.0 {
        PG_RETURN_NULL!(fcinfo);
    }

    /*
     * The intercept is given by (Sy - dy) / N, where dy = Sx * Sxy / Sxx.
     * However, when computing dy, the intermediate product Sx * Sxy might
     * underflow or overflow.  If so, we can recover by decomposing Sx, Sxy,
     * and Sxx into normalized mantissa and integer power-of-two components,
     * computing the corresponding components of dy, and then recomposing dy.
     * We avoid doing this if Sx, Sxy, or Sxx are infinite or NaN, since the
     * exponent returned by frexp() is unspecified in those cases (and the
     * final result would be the same in any case).
     */
    dy = Sx * Sxy / Sxx;
    if (dy == 0.0 || isinf(dy) != 0)
        && !(isinf(Sx) != 0
            || isinf(Sxy) != 0
            || isinf(Sxx) != 0
            || isnan(Sx) != 0
            || isnan(Sxy) != 0
            || isnan(Sxx) != 0)
    {
        let m_Sx: float8;
        let m_Sxy: float8;
        let m_Sxx: float8;
        let m_dy: float8;
        let mut n_Sx: c_int = 0;
        let mut n_Sxy: c_int = 0;
        let mut n_Sxx: c_int = 0;
        let n_dy: c_int;

        m_Sx = frexp(Sx, &raw mut n_Sx);
        m_Sxy = frexp(Sxy, &raw mut n_Sxy);
        m_Sxx = frexp(Sxx, &raw mut n_Sxx);

        m_dy = m_Sx * m_Sxy / m_Sxx;
        /*
         * frexp() of a finite double gives an exponent in [-1073, 1024], so
         * this cannot overflow.
         */
        n_dy = n_Sx + n_Sxy - n_Sxx;

        dy = ldexp(m_dy, n_dy);
    }

    Float8GetDatum((Sy - dy) / N)
}

/*
 *		====================================
 *		MIXED-PRECISION ARITHMETIC OPERATORS
 *		====================================
 */

/*
 *		float48pl		- returns arg1 + arg2
 *		float48mi		- returns arg1 - arg2
 *		float48mul		- returns arg1 * arg2
 *		float48div		- returns arg1 / arg2
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float48pl(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);

    Float8GetDatum(float8_pl(arg1 as float8, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float48mi(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);

    Float8GetDatum(float8_mi(arg1 as float8, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float48mul(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);

    Float8GetDatum(float8_mul(arg1 as float8, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float48div(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);

    Float8GetDatum(float8_div(arg1 as float8, arg2))
}

/*
 *		float84pl		- returns arg1 + arg2
 *		float84mi		- returns arg1 - arg2
 *		float84mul		- returns arg1 * arg2
 *		float84div		- returns arg1 / arg2
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float84pl(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float4 = PG_GETARG_FLOAT4(fcinfo, 1);

    Float8GetDatum(float8_pl(arg1, arg2 as float8))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float84mi(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float4 = PG_GETARG_FLOAT4(fcinfo, 1);

    Float8GetDatum(float8_mi(arg1, arg2 as float8))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float84mul(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float4 = PG_GETARG_FLOAT4(fcinfo, 1);

    Float8GetDatum(float8_mul(arg1, arg2 as float8))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float84div(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float4 = PG_GETARG_FLOAT4(fcinfo, 1);

    Float8GetDatum(float8_div(arg1, arg2 as float8))
}

/*
 *		====================
 *		COMPARISON OPERATORS
 *		====================
 */

/*
 *		float48{eq,ne,lt,le,gt,ge}		- float4/float8 comparison operations
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float48eq(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);

    BoolGetDatum(float8_eq(arg1 as float8, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float48ne(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);

    BoolGetDatum(float8_ne(arg1 as float8, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float48lt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);

    BoolGetDatum(float8_lt(arg1 as float8, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float48le(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);

    BoolGetDatum(float8_le(arg1 as float8, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float48gt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);

    BoolGetDatum(float8_gt(arg1 as float8, arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float48ge(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let arg2: float8 = PG_GETARG_FLOAT8(fcinfo, 1);

    BoolGetDatum(float8_ge(arg1 as float8, arg2))
}

/*
 *		float84{eq,ne,lt,le,gt,ge}		- float8/float4 comparison operations
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float84eq(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float4 = PG_GETARG_FLOAT4(fcinfo, 1);

    BoolGetDatum(float8_eq(arg1, arg2 as float8))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float84ne(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float4 = PG_GETARG_FLOAT4(fcinfo, 1);

    BoolGetDatum(float8_ne(arg1, arg2 as float8))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float84lt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float4 = PG_GETARG_FLOAT4(fcinfo, 1);

    BoolGetDatum(float8_lt(arg1, arg2 as float8))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float84le(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float4 = PG_GETARG_FLOAT4(fcinfo, 1);

    BoolGetDatum(float8_le(arg1, arg2 as float8))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float84gt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float4 = PG_GETARG_FLOAT4(fcinfo, 1);

    BoolGetDatum(float8_gt(arg1, arg2 as float8))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float84ge(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let arg2: float4 = PG_GETARG_FLOAT4(fcinfo, 1);

    BoolGetDatum(float8_ge(arg1, arg2 as float8))
}

/*
 * Implements the float8 version of the width_bucket() function
 * defined by SQL2003. See also width_bucket_numeric().
 *
 * 'bound1' and 'bound2' are the lower and upper bounds of the
 * histogram's range, respectively. 'count' is the number of buckets
 * in the histogram. width_bucket() returns an integer indicating the
 * bucket number that 'operand' belongs to in an equiwidth histogram
 * with the specified characteristics. An operand smaller than the
 * lower bound is assigned to bucket 0. An operand greater than or equal
 * to the upper bound is assigned to an additional bucket (with number
 * count+1). We don't allow the histogram bounds to be NaN or +/- infinity,
 * but we do allow those values for the operand (taking NaN to be larger
 * than any other value, as we do in comparisons).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn width_bucket_float8(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(width_bucket_float8);
    let operand: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let bound1: float8 = PG_GETARG_FLOAT8(fcinfo, 1);
    let bound2: float8 = PG_GETARG_FLOAT8(fcinfo, 2);
    let count: int32 = PG_GETARG_INT32(fcinfo, 3);
    let mut result: int32 = 0;

    if count <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_ARGUMENT_FOR_WIDTH_BUCKET_FUNCTION),
            errmsg!("count must be greater than zero")
        );
    }

    if isnan(bound1) != 0 || isnan(bound2) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_ARGUMENT_FOR_WIDTH_BUCKET_FUNCTION),
            errmsg!("lower and upper bounds cannot be NaN")
        );
    }

    if isinf(bound1) != 0 || isinf(bound2) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_ARGUMENT_FOR_WIDTH_BUCKET_FUNCTION),
            errmsg!("lower and upper bounds must be finite")
        );
    }

    /*
     * In both in-range branches below, the double converted to int32 is
     * count times a quotient in [0, 1]: the bounds are finite and distinct,
     * the operand lies between them, and rounding is monotonic, so the
     * numerator is no larger than the denominator and neither is negative
     * or NaN.  The product therefore lies in [0, count], inside int32, and
     * the conversion is the C's.
     */
    if bound1 < bound2 {
        if isnan(operand) != 0 || operand >= bound2 {
            if pg_add_s32_overflow(count, 1, &raw mut result) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                    errmsg!("integer out of range")
                );
            }
        } else if operand < bound1 {
            result = 0;
        } else {
            /* the int 2 converts to double, here and below */
            if isinf(bound2 - bound1) == 0 {
                /* The quotient is surely in [0,1], so this can't overflow */
                result = (count as float8 * ((operand - bound1) / (bound2 - bound1))) as int32;
            } else {
                /*
                 * We get here if bound2 - bound1 overflows DBL_MAX.  Since
                 * both bounds are finite, their difference can't exceed twice
                 * DBL_MAX; so we can perform the computation without overflow
                 * by dividing all the inputs by 2.  That should be exact too,
                 * except in the case where a very small operand underflows to
                 * zero, which would have negligible impact on the result
                 * given such large bounds.
                 */
                result = (count as float8
                    * ((operand / 2.0 - bound1 / 2.0) / (bound2 / 2.0 - bound1 / 2.0)))
                    as int32;
            }
            /* The quotient could round to 1.0, which would be a lie */
            if result >= count {
                result = count - 1;
            }
            /* Having done that, we can add 1 without fear of overflow */
            result += 1;
        }
    } else if bound1 > bound2 {
        if isnan(operand) != 0 || operand > bound1 {
            result = 0;
        } else if operand <= bound2 {
            if pg_add_s32_overflow(count, 1, &raw mut result) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                    errmsg!("integer out of range")
                );
            }
        } else {
            if isinf(bound1 - bound2) == 0 {
                result = (count as float8 * ((bound1 - operand) / (bound1 - bound2))) as int32;
            } else {
                result = (count as float8
                    * ((bound1 / 2.0 - operand / 2.0) / (bound1 / 2.0 - bound2 / 2.0)))
                    as int32;
            }
            if result >= count {
                result = count - 1;
            }
            result += 1;
        }
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_ARGUMENT_FOR_WIDTH_BUCKET_FUNCTION),
            errmsg!("lower bound cannot equal upper bound")
        );
        /* result = 0; keep the compiler quiet: not needed, ereport!(ERROR) has type ! */
    }

    Int32GetDatum(result)
}
