/*-------------------------------------------------------------------------
 *
 * numeric.rs
 *	  An exact numeric data type for the Postgres database system
 *
 * Original coding 1998, Jan Wieck.  Heavily revised 2003, Tom Lane.
 *
 * Many of the algorithmic ideas are borrowed from David M. Smith's "FM"
 * multiple-precision math library, most recently published as Algorithm
 * 786: Multiple-Precision Complex Arithmetic and Functions, ACM
 * Transactions on Mathematical Software, Vol. 24, No. 4, December 1998,
 * pages 359-367.
 *
 * Copyright (c) 1998-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/numeric.rs
 *
 * Ported from numeric.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_double, c_int, c_uchar, c_uint, c_void};
use core::mem::{MaybeUninit, size_of, size_of_val, zeroed};
use core::ptr::{null, null_mut};

use pg_sys::libc::{
    DBL_DIG, FLT_DIG, HUGE_VAL, UINT_MAX, abs, fabs, isinf, isnan, isspace, isxdigit, log, log10,
    memcpy, memmove, memset, sqrt, strchr, strlen, strtod,
};
use pg_sys::*;

pg_check_decl!(numeric_in(_));
pg_check_decl!(numeric_out(_));
pg_check_decl!(numeric_is_nan(_));
pg_check_decl!(numeric_is_inf(_));
pg_check_decl!(numeric_maximum_size(_));
pg_check_decl!(numeric_out_sci(_, _));
pg_check_decl!(numeric_normalize(_));
pg_check_decl!(numeric_recv(_));
pg_check_decl!(numeric_send(_));
pg_check_decl!(numeric_support(_));
pg_check_decl!(numeric(_));
pg_check_decl!(make_numeric_typmod_safe(_, _, _));
pg_check_decl!(numerictypmodin(_));
pg_check_decl!(numerictypmodout(_));
pg_check_decl!(numeric_abs(_));
pg_check_decl!(numeric_uminus(_));
pg_check_decl!(numeric_uplus(_));
pg_check_decl!(numeric_sign(_));
pg_check_decl!(numeric_round(_));
pg_check_decl!(numeric_trunc(_));
pg_check_decl!(numeric_ceil(_));
pg_check_decl!(numeric_floor(_));
pg_check_decl!(generate_series_numeric(_));
pg_check_decl!(generate_series_step_numeric(_));
pg_check_decl!(generate_series_numeric_support(_));
pg_check_decl!(width_bucket_numeric(_));
pg_check_decl!(numeric_sortsupport(_));
pg_check_decl!(numeric_cmp(_));
pg_check_decl!(numeric_eq(_));
pg_check_decl!(numeric_ne(_));
pg_check_decl!(numeric_gt(_));
pg_check_decl!(numeric_ge(_));
pg_check_decl!(numeric_lt(_));
pg_check_decl!(numeric_le(_));
pg_check_decl!(in_range_numeric_numeric(_));
pg_check_decl!(hash_numeric(_));
pg_check_decl!(hash_numeric_extended(_));
pg_check_decl!(numeric_add(_));
pg_check_decl!(numeric_add_safe(_, _, _));
pg_check_decl!(numeric_sub(_));
pg_check_decl!(numeric_sub_safe(_, _, _));
pg_check_decl!(numeric_mul(_));
pg_check_decl!(numeric_mul_safe(_, _, _));
pg_check_decl!(numeric_div(_));
pg_check_decl!(numeric_div_safe(_, _, _));
pg_check_decl!(numeric_div_trunc(_));
pg_check_decl!(numeric_mod(_));
pg_check_decl!(numeric_mod_safe(_, _, _));
pg_check_decl!(numeric_inc(_));
pg_check_decl!(numeric_smaller(_));
pg_check_decl!(numeric_larger(_));
pg_check_decl!(numeric_gcd(_));
pg_check_decl!(numeric_lcm(_));
pg_check_decl!(numeric_fac(_));
pg_check_decl!(numeric_sqrt(_));
pg_check_decl!(numeric_exp(_));
pg_check_decl!(numeric_ln(_));
pg_check_decl!(numeric_log(_));
pg_check_decl!(numeric_power(_));
pg_check_decl!(numeric_scale(_));
pg_check_decl!(numeric_min_scale(_));
pg_check_decl!(numeric_trim_scale(_));
pg_check_decl!(random_numeric(_, _, _));
pg_check_decl!(int64_to_numeric(_));
pg_check_decl!(int64_div_fast_to_numeric(_, _));
pg_check_decl!(int4_numeric(_));
pg_check_decl!(numeric_int4_safe(_, _));
pg_check_decl!(numeric_int4(_));
pg_check_decl!(int8_numeric(_));
pg_check_decl!(numeric_int8_safe(_, _));
pg_check_decl!(numeric_int8(_));
pg_check_decl!(int2_numeric(_));
pg_check_decl!(numeric_int2(_));
pg_check_decl!(float8_numeric(_));
pg_check_decl!(numeric_float8(_));
pg_check_decl!(numeric_float8_no_overflow(_));
pg_check_decl!(float4_numeric(_));
pg_check_decl!(numeric_float4(_));
pg_check_decl!(numeric_pg_lsn(_));
pg_check_decl!(numeric_accum(_));
pg_check_decl!(numeric_combine(_));
pg_check_decl!(numeric_avg_accum(_));
pg_check_decl!(numeric_avg_combine(_));
pg_check_decl!(numeric_avg_serialize(_));
pg_check_decl!(numeric_avg_deserialize(_));
pg_check_decl!(numeric_serialize(_));
pg_check_decl!(numeric_deserialize(_));
pg_check_decl!(numeric_accum_inv(_));
pg_check_decl!(int2_accum(_));
pg_check_decl!(int4_accum(_));
pg_check_decl!(int8_accum(_));
pg_check_decl!(numeric_poly_combine(_));
pg_check_decl!(numeric_poly_serialize(_));
pg_check_decl!(numeric_poly_deserialize(_));
pg_check_decl!(int8_avg_accum(_));
pg_check_decl!(int8_avg_combine(_));
pg_check_decl!(int8_avg_serialize(_));
pg_check_decl!(int8_avg_deserialize(_));
pg_check_decl!(int2_accum_inv(_));
pg_check_decl!(int4_accum_inv(_));
pg_check_decl!(int8_accum_inv(_));
pg_check_decl!(int8_avg_accum_inv(_));
pg_check_decl!(numeric_poly_sum(_));
pg_check_decl!(numeric_poly_avg(_));
pg_check_decl!(numeric_avg(_));
pg_check_decl!(numeric_sum(_));
pg_check_decl!(numeric_var_samp(_));
pg_check_decl!(numeric_stddev_samp(_));
pg_check_decl!(numeric_var_pop(_));
pg_check_decl!(numeric_stddev_pop(_));
pg_check_decl!(numeric_poly_var_samp(_));
pg_check_decl!(numeric_poly_stddev_samp(_));
pg_check_decl!(numeric_poly_var_pop(_));
pg_check_decl!(numeric_poly_stddev_pop(_));
pg_check_decl!(int2_sum(_));
pg_check_decl!(int4_sum(_));
pg_check_decl!(int8_sum(_));
pg_check_decl!(int2_avg_accum(_));
pg_check_decl!(int4_avg_accum(_));
pg_check_decl!(int4_avg_combine(_));
pg_check_decl!(int2_avg_accum_inv(_));
pg_check_decl!(int4_avg_accum_inv(_));
pg_check_decl!(int8_avg(_));
pg_check_decl!(int2int4_sum(_));

/* ----------
 * Uncomment the following to enable compilation of dump_numeric()
 * and dump_var() and to get a dump of any result produced by make_result().
 * ----------
 */
/* #define NUMERIC_DEBUG */
/*
 * In the port, NUMERIC_DEBUG is a cfg of the same name (port/RULES.md,
 * section 8): build with RUSTFLAGS="--cfg NUMERIC_DEBUG".
 */

/* ----------
 * Local data types
 *
 * Numeric values are represented in a base-NBASE floating point format.
 * Each "digit" ranges from 0 to NBASE-1.  The type NumericDigit is signed
 * and wide enough to store a digit.  We assume that NBASE*NBASE can fit in
 * an int.  Although the purely calculational routines could handle any even
 * NBASE that's less than sqrt(INT_MAX), in practice we are only interested
 * in NBASE a power of ten, so that I/O conversions and decimal rounding
 * are easy.  Also, it's actually more efficient if NBASE is rather less than
 * sqrt(INT_MAX), so that there is "headroom" for mul_var and div_var to
 * postpone processing carries.
 *
 * Values of NBASE other than 10000 are considered of historical interest only
 * and are no longer supported in any sense; no mechanism exists for the client
 * to discover the base, so every client supporting binary mode expects the
 * base-10000 format.  If you plan to change this, also note the numeric
 * abbreviation code, which assumes NBASE=10000.
 * ----------
 */

/*
 * The C chooses among three sets of definitions with "#if 0" / "#if 1",
 * literal conditions that are not configuration symbols: only the third set
 * (NBASE 10000) is ever compiled, and choosing another means editing the
 * source.  The port carries the compiled set; the other two are kept here as
 * the C has them.  Choosing one of them would mean replacing the constants
 * and the NumericDigit type below, and the "#if DEC_DIGITS == ..." choices
 * further down (const_zero_point_nine_data, const_one_point_one_data,
 * round_powers), which follow DEC_DIGITS; the assertion after round_powers
 * stops the build if DEC_DIGITS is changed without them.
 *
 * #if 0
 * #define NBASE		10
 * #define HALF_NBASE	5
 * #define DEC_DIGITS	1			/* decimal digits per NBASE digit */
 * #define MUL_GUARD_DIGITS	4	/* these are measured in NBASE digits */
 * #define DIV_GUARD_DIGITS	8
 *
 * typedef signed char NumericDigit;
 * #endif
 *
 * #if 0
 * #define NBASE		100
 * #define HALF_NBASE	50
 * #define DEC_DIGITS	2			/* decimal digits per NBASE digit */
 * #define MUL_GUARD_DIGITS	3	/* these are measured in NBASE digits */
 * #define DIV_GUARD_DIGITS	6
 *
 * typedef signed char NumericDigit;
 * #endif
 */

/* #if 1 */
const NBASE: c_int = 10000;
const HALF_NBASE: c_int = 5000;
const DEC_DIGITS: c_int = 4; /* decimal digits per NBASE digit */
const MUL_GUARD_DIGITS: c_int = 2; /* these are measured in NBASE digits */
const DIV_GUARD_DIGITS: c_int = 4;

type NumericDigit = int16;
/* #endif */

/* #define NBASE_SQR	(NBASE * NBASE) */
const NBASE_SQR: c_int = NBASE * NBASE;

/*
 * The Numeric type as stored on disk.
 *
 * If the high bits of the first word of a NumericChoice (n_header, or
 * n_short.n_header, or n_long.n_sign_dscale) are NUMERIC_SHORT, then the
 * numeric follows the NumericShort format; if they are NUMERIC_POS or
 * NUMERIC_NEG, it follows the NumericLong format. If they are NUMERIC_SPECIAL,
 * the value is a NaN or Infinity.  We currently always store SPECIAL values
 * using just two bytes (i.e. only n_header), but previous releases used only
 * the NumericLong format, so we might find 4-byte NaNs (though not infinities)
 * on disk if a database has been migrated using pg_upgrade.  In either case,
 * the low-order bits of a special value's header are reserved and currently
 * should always be set to zero.
 *
 * In the NumericShort format, the remaining 14 bits of the header word
 * (n_short.n_header) are allocated as follows: 1 for sign (positive or
 * negative), 6 for dynamic scale, and 7 for weight.  In practice, most
 * commonly-encountered values can be represented this way.
 *
 * In the NumericLong format, the remaining 14 bits of the header word
 * (n_long.n_sign_dscale) represent the display scale; and the weight is
 * stored separately in n_weight.
 *
 * NOTE: by convention, values in the packed form have been stripped of
 * all leading and trailing zero digits (where a "digit" is of base NBASE).
 * In particular, if the value is zero, there will be no digits at all!
 * The weight is arbitrary in that case, but we normally set it to zero.
 */

#[repr(C)]
#[derive(Clone, Copy)]
struct NumericShort {
    n_header: uint16,          /* Sign + display scale + weight */
    n_data: [NumericDigit; 0], /* Digits; FLEXIBLE_ARRAY_MEMBER */
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NumericLong {
    n_sign_dscale: uint16,     /* Sign + display scale */
    n_weight: int16,           /* Weight of 1st digit	*/
    n_data: [NumericDigit; 0], /* Digits; FLEXIBLE_ARRAY_MEMBER */
}

#[repr(C)]
union NumericChoice {
    n_header: uint16,      /* Header word */
    n_long: NumericLong,   /* Long form (4-byte header) */
    n_short: NumericShort, /* Short form (2-byte header) */
}

/*
 * utils/numeric.h declares struct NumericData without defining it, so the
 * bindings carry it as an opaque pg_sys::NumericData, and Numeric as a
 * pointer to that.  The definition here is a type of its own, which shadows
 * the opaque one in this file, as does the typedef below.  The exported
 * functions take and return pg_sys::Numeric, as their declarations say, and
 * convert the pointer on the way in or out.
 */
#[repr(C)]
struct NumericData {
    vl_len_: int32,        /* varlena header (do not touch directly!) */
    choice: NumericChoice, /* choice of format */
}

/* typedef struct NumericData *Numeric; (utils/numeric.h) */
type Numeric = *mut NumericData;

/*
 * Interpretation of high bits.
 */

const NUMERIC_SIGN_MASK: c_int = 0xC000;
const NUMERIC_POS: c_int = 0x0000;
const NUMERIC_NEG: c_int = 0x4000;
const NUMERIC_SHORT: c_int = 0x8000;
const NUMERIC_SPECIAL: c_int = 0xC000;

/*
 * The accessor macros below are functions of a Numeric.  The header words are
 * uint16; the C promotes them to int before every operation, so each twin
 * reads the field "as c_int" first and computes in c_int, the type of the C
 * expression.
 */

/* #define NUMERIC_FLAGBITS(n) ((n)->choice.n_header & NUMERIC_SIGN_MASK) */
#[inline(always)]
unsafe fn NUMERIC_FLAGBITS(n: Numeric) -> c_int {
    (*n).choice.n_header as c_int & NUMERIC_SIGN_MASK
}

/* #define NUMERIC_IS_SHORT(n)		(NUMERIC_FLAGBITS(n) == NUMERIC_SHORT) */
#[inline(always)]
unsafe fn NUMERIC_IS_SHORT(n: Numeric) -> bool {
    NUMERIC_FLAGBITS(n) == NUMERIC_SHORT
}

/* #define NUMERIC_IS_SPECIAL(n)	(NUMERIC_FLAGBITS(n) == NUMERIC_SPECIAL) */
#[inline(always)]
unsafe fn NUMERIC_IS_SPECIAL(n: Numeric) -> bool {
    NUMERIC_FLAGBITS(n) == NUMERIC_SPECIAL
}

/*
 * #define NUMERIC_HDRSZ	(VARHDRSZ + sizeof(uint16) + sizeof(int16))
 * #define NUMERIC_HDRSZ_SHORT (VARHDRSZ + sizeof(uint16))
 *
 * VARHDRSZ is an int32, converted to size_t for the sums.
 */
const NUMERIC_HDRSZ: Size = VARHDRSZ as Size + size_of::<uint16>() + size_of::<int16>();
const NUMERIC_HDRSZ_SHORT: Size = VARHDRSZ as Size + size_of::<uint16>();

/*
 * If the flag bits are NUMERIC_SHORT or NUMERIC_SPECIAL, we want the short
 * header; otherwise, we want the long one.  Instead of testing against each
 * value, we can just look at the high bit, for a slight efficiency gain.
 */
/* #define NUMERIC_HEADER_IS_SHORT(n)	(((n)->choice.n_header & 0x8000) != 0) */
#[inline(always)]
unsafe fn NUMERIC_HEADER_IS_SHORT(n: Numeric) -> bool {
    ((*n).choice.n_header as c_int & 0x8000) != 0
}

/*
 * #define NUMERIC_HEADER_SIZE(n) \
 *	(VARHDRSZ + sizeof(uint16) + \
 *	 (NUMERIC_HEADER_IS_SHORT(n) ? 0 : sizeof(int16)))
 *
 * The conditional has type size_t (its int 0 is converted), and so has the
 * sum.
 */
#[inline(always)]
unsafe fn NUMERIC_HEADER_SIZE(n: Numeric) -> Size {
    VARHDRSZ as Size
        + size_of::<uint16>()
        + (if NUMERIC_HEADER_IS_SHORT(n) {
            0 as Size
        } else {
            size_of::<int16>()
        })
}

/*
 * Definitions for special values (NaN, positive infinity, negative infinity).
 *
 * The two bits after the NUMERIC_SPECIAL bits are 00 for NaN, 01 for positive
 * infinity, 11 for negative infinity.  (This makes the sign bit match where
 * it is in a short-format value, though we make no use of that at present.)
 * We could mask off the remaining bits before testing the active bits, but
 * currently those bits must be zeroes, so masking would just add cycles.
 */
const NUMERIC_EXT_SIGN_MASK: c_int = 0xF000; /* high bits plus NaN/Inf flag bits */
const NUMERIC_NAN: c_int = 0xC000;
const NUMERIC_PINF: c_int = 0xD000;
const NUMERIC_NINF: c_int = 0xF000;
const NUMERIC_INF_SIGN_MASK: c_int = 0x2000;

/* #define NUMERIC_EXT_FLAGBITS(n)	((n)->choice.n_header & NUMERIC_EXT_SIGN_MASK) */
#[inline(always)]
unsafe fn NUMERIC_EXT_FLAGBITS(n: Numeric) -> c_int {
    (*n).choice.n_header as c_int & NUMERIC_EXT_SIGN_MASK
}

/* #define NUMERIC_IS_NAN(n)		((n)->choice.n_header == NUMERIC_NAN) */
#[inline(always)]
unsafe fn NUMERIC_IS_NAN(n: Numeric) -> bool {
    (*n).choice.n_header as c_int == NUMERIC_NAN
}

/* #define NUMERIC_IS_PINF(n)		((n)->choice.n_header == NUMERIC_PINF) */
#[inline(always)]
unsafe fn NUMERIC_IS_PINF(n: Numeric) -> bool {
    (*n).choice.n_header as c_int == NUMERIC_PINF
}

/* #define NUMERIC_IS_NINF(n)		((n)->choice.n_header == NUMERIC_NINF) */
#[inline(always)]
unsafe fn NUMERIC_IS_NINF(n: Numeric) -> bool {
    (*n).choice.n_header as c_int == NUMERIC_NINF
}

/*
 * #define NUMERIC_IS_INF(n) \
 *	(((n)->choice.n_header & ~NUMERIC_INF_SIGN_MASK) == NUMERIC_PINF)
 *
 * ~NUMERIC_INF_SIGN_MASK is a negative int; the promoted header is masked
 * with it in int.
 */
#[inline(always)]
unsafe fn NUMERIC_IS_INF(n: Numeric) -> bool {
    ((*n).choice.n_header as c_int & !NUMERIC_INF_SIGN_MASK) == NUMERIC_PINF
}

/*
 * Short format definitions.
 */

const NUMERIC_SHORT_SIGN_MASK: c_int = 0x2000;
const NUMERIC_SHORT_DSCALE_MASK: c_int = 0x1F80;
const NUMERIC_SHORT_DSCALE_SHIFT: c_int = 7;
/*
 * #define NUMERIC_SHORT_DSCALE_MAX		\
 *	(NUMERIC_SHORT_DSCALE_MASK >> NUMERIC_SHORT_DSCALE_SHIFT)
 */
const NUMERIC_SHORT_DSCALE_MAX: c_int = NUMERIC_SHORT_DSCALE_MASK >> NUMERIC_SHORT_DSCALE_SHIFT;
const NUMERIC_SHORT_WEIGHT_SIGN_MASK: c_int = 0x0040;
const NUMERIC_SHORT_WEIGHT_MASK: c_int = 0x003F;
const NUMERIC_SHORT_WEIGHT_MAX: c_int = NUMERIC_SHORT_WEIGHT_MASK;
/* #define NUMERIC_SHORT_WEIGHT_MIN		(-(NUMERIC_SHORT_WEIGHT_MASK+1)) */
const NUMERIC_SHORT_WEIGHT_MIN: c_int = -(NUMERIC_SHORT_WEIGHT_MASK + 1);

/*
 * Extract sign, display scale, weight.  These macros extract field values
 * suitable for the NumericVar format from the Numeric (on-disk) format.
 *
 * Note that we don't trouble to ensure that dscale and weight read as zero
 * for an infinity; however, that doesn't matter since we never convert
 * "special" numerics to NumericVar form.  Only the constants defined below
 * (const_nan, etc) ever represent a non-finite value as a NumericVar.
 */

const NUMERIC_DSCALE_MASK: c_int = 0x3FFF;
const NUMERIC_DSCALE_MAX: c_int = NUMERIC_DSCALE_MASK;

/*
 * #define NUMERIC_SIGN(n) \
 *	(NUMERIC_IS_SHORT(n) ? \
 *		(((n)->choice.n_short.n_header & NUMERIC_SHORT_SIGN_MASK) ? \
 *		 NUMERIC_NEG : NUMERIC_POS) : \
 *		(NUMERIC_IS_SPECIAL(n) ? \
 *		 NUMERIC_EXT_FLAGBITS(n) : NUMERIC_FLAGBITS(n)))
 */
#[inline(always)]
unsafe fn NUMERIC_SIGN(n: Numeric) -> c_int {
    if NUMERIC_IS_SHORT(n) {
        if ((*n).choice.n_short.n_header as c_int & NUMERIC_SHORT_SIGN_MASK) != 0 {
            NUMERIC_NEG
        } else {
            NUMERIC_POS
        }
    } else {
        if NUMERIC_IS_SPECIAL(n) {
            NUMERIC_EXT_FLAGBITS(n)
        } else {
            NUMERIC_FLAGBITS(n)
        }
    }
}

/*
 * #define NUMERIC_DSCALE(n)	(NUMERIC_HEADER_IS_SHORT((n)) ? \
 *	((n)->choice.n_short.n_header & NUMERIC_SHORT_DSCALE_MASK) \
 *		>> NUMERIC_SHORT_DSCALE_SHIFT \
 *	: ((n)->choice.n_long.n_sign_dscale & NUMERIC_DSCALE_MASK))
 */
#[inline(always)]
unsafe fn NUMERIC_DSCALE(n: Numeric) -> c_int {
    if NUMERIC_HEADER_IS_SHORT(n) {
        ((*n).choice.n_short.n_header as c_int & NUMERIC_SHORT_DSCALE_MASK)
            >> NUMERIC_SHORT_DSCALE_SHIFT
    } else {
        (*n).choice.n_long.n_sign_dscale as c_int & NUMERIC_DSCALE_MASK
    }
}

/*
 * #define NUMERIC_WEIGHT(n)	(NUMERIC_HEADER_IS_SHORT((n)) ? \
 *	(((n)->choice.n_short.n_header & NUMERIC_SHORT_WEIGHT_SIGN_MASK ? \
 *		~NUMERIC_SHORT_WEIGHT_MASK : 0) \
 *	 | ((n)->choice.n_short.n_header & NUMERIC_SHORT_WEIGHT_MASK)) \
 *	: ((n)->choice.n_long.n_weight))
 *
 * ~NUMERIC_SHORT_WEIGHT_MASK is the negative int ~0x3F: OR-ing it in sign
 * extends the 7-bit weight.  The long form's int16 weight is promoted to int.
 */
#[inline(always)]
unsafe fn NUMERIC_WEIGHT(n: Numeric) -> c_int {
    if NUMERIC_HEADER_IS_SHORT(n) {
        (if ((*n).choice.n_short.n_header as c_int & NUMERIC_SHORT_WEIGHT_SIGN_MASK) != 0 {
            !NUMERIC_SHORT_WEIGHT_MASK
        } else {
            0
        }) | ((*n).choice.n_short.n_header as c_int & NUMERIC_SHORT_WEIGHT_MASK)
    } else {
        (*n).choice.n_long.n_weight as c_int
    }
}

/*
 * Maximum weight of a stored Numeric value (based on the use of int16 for the
 * weight in NumericLong).  Note that intermediate values held in NumericVar
 * and NumericSumAccum variables may have much larger weights.
 */
/* #define NUMERIC_WEIGHT_MAX			PG_INT16_MAX */
const NUMERIC_WEIGHT_MAX: c_int = PG_INT16_MAX;

/* ----------
 * NumericVar is the format we use for arithmetic.  The digit-array part
 * is the same as the NumericData storage format, but the header is more
 * complex.
 *
 * The value represented by a NumericVar is determined by the sign, weight,
 * ndigits, and digits[] array.  If it is a "special" value (NaN or Inf)
 * then only the sign field matters; ndigits should be zero, and the weight
 * and dscale fields are ignored.
 *
 * Note: the first digit of a NumericVar's value is assumed to be multiplied
 * by NBASE ** weight.  Another way to say it is that there are weight+1
 * digits before the decimal point.  It is possible to have weight < 0.
 *
 * buf points at the physical start of the palloc'd digit buffer for the
 * NumericVar.  digits points at the first digit in actual use (the one
 * with the specified weight).  We normally leave an unused digit or two
 * (preset to zeroes) between buf and digits, so that there is room to store
 * a carry out of the top digit without reallocating space.  We just need to
 * decrement digits (and increment weight) to make room for the carry digit.
 * (There is no such extra space in a numeric value stored in the database,
 * only in a NumericVar in memory.)
 *
 * If buf is NULL then the digit buffer isn't actually palloc'd and should
 * not be freed --- see the constants below for an example.
 *
 * dscale, or display scale, is the nominal precision expressed as number
 * of digits after the decimal point (it must always be >= 0 at present).
 * dscale may be more than the number of physically stored fractional digits,
 * implying that we have suppressed storage of significant trailing zeroes.
 * It should never be less than the number of stored digits, since that would
 * imply hiding digits that are present.  NOTE that dscale is always expressed
 * in *decimal* digits, and so it may correspond to a fractional number of
 * base-NBASE digits --- divide by DEC_DIGITS to convert to NBASE digits.
 *
 * rscale, or result scale, is the target precision for a computation.
 * Like dscale it is expressed as number of *decimal* digits after the decimal
 * point, and is always >= 0 at present.
 * Note that rscale is not stored in variables --- it's figured on-the-fly
 * from the dscales of the inputs.
 *
 * While we consistently use "weight" to refer to the base-NBASE weight of
 * a numeric value, it is convenient in some scale-related calculations to
 * make use of the base-10 weight (ie, the approximate log10 of the value).
 * To avoid confusion, such a decimal-units weight is called a "dweight".
 *
 * NB: All the variable-level functions are written in a style that makes it
 * possible to give one and the same variable as argument and destination.
 * This is feasible because the digit buffer is separate from the variable.
 * ----------
 */
/*
 * Copy, because the C assigns whole NumericVars ("NumericVar steploc =
 * const_one;").  A local that the C leaves uninitialized is declared
 * "zeroed()" (port/RULES.md, section 2), and the variables are always passed
 * by raw pointer, never by reference, since the C passes one variable as
 * both argument and destination.
 */
#[repr(C)]
#[derive(Clone, Copy)]
struct NumericVar {
    ndigits: c_int,            /* # of digits in digits[] - can be 0! */
    weight: c_int,             /* weight of first digit */
    sign: c_int,               /* NUMERIC_POS, _NEG, _NAN, _PINF, or _NINF */
    dscale: c_int,             /* display scale */
    buf: *mut NumericDigit,    /* start of palloc'd space for digits[] */
    digits: *mut NumericDigit, /* base-NBASE digits */
}

/* The constant NumericVars below are statics, as in the C. */
unsafe impl Sync for NumericVar {}

/* ----------
 * Data for generate_series
 * ----------
 */
#[repr(C)]
struct generate_series_numeric_fctx {
    current: NumericVar,
    stop: NumericVar,
    step: NumericVar,
}

/* ----------
 * Sort support.
 * ----------
 */
#[repr(C)]
struct NumericSortSupport {
    buf: *mut c_void,   /* buffer for short varlenas */
    input_count: int64, /* number of non-null values seen */
    estimating: bool,   /* true if estimating cardinality */

    abbr_card: hyperLogLogState, /* cardinality estimator */
}

/* ----------
 * Fast sum accumulator.
 *
 * NumericSumAccum is used to implement SUM(), and other standard aggregates
 * that track the sum of input values.  It uses 32-bit integers to store the
 * digits, instead of the normal 16-bit integers (with NBASE=10000).  This
 * way, we can safely accumulate up to NBASE - 1 values without propagating
 * carry, before risking overflow of any of the digits.  'num_uncarried'
 * tracks how many values have been accumulated without propagating carry.
 *
 * Positive and negative values are accumulated separately, in 'pos_digits'
 * and 'neg_digits'.  This is simpler and faster than deciding whether to add
 * or subtract from the current value, for each new value (see sub_var() for
 * the logic we avoid by doing this).  Both buffers are of same size, and
 * have the same weight and scale.  In accum_sum_final(), the positive and
 * negative sums are added together to produce the final result.
 *
 * When a new value has a larger ndigits or weight than the accumulator
 * currently does, the accumulator is enlarged to accommodate the new value.
 * We normally have one zero digit reserved for carry propagation, and that
 * is indicated by the 'have_carry_space' flag.  When accum_sum_carry() uses
 * up the reserved digit, it clears the 'have_carry_space' flag.  The next
 * call to accum_sum_add() will enlarge the buffer, to make room for the
 * extra digit, and set the flag again.
 *
 * To initialize a new accumulator, simply reset all fields to zeros.
 *
 * The accumulator does not handle NaNs.
 * ----------
 */
#[repr(C)]
struct NumericSumAccum {
    ndigits: c_int,
    weight: c_int,
    dscale: c_int,
    num_uncarried: c_int,
    have_carry_space: bool,
    pos_digits: *mut int32,
    neg_digits: *mut int32,
}

/*
 * We define our own macros for packing and unpacking abbreviated-key
 * representations, just to have a notational indication that that's
 * what we're doing.  Now that sizeof(Datum) is always 8, we can rely
 * on fitting an int64 into Datum.
 *
 * The range of abbreviations for finite values is from +PG_INT64_MAX
 * to -PG_INT64_MAX.  NaN has the abbreviation PG_INT64_MIN, and we
 * define the sort ordering to make that work out properly (see further
 * comments below).  PINF and NINF share the abbreviations of the largest
 * and smallest finite abbreviation classes.
 */
/* #define NumericAbbrevGetDatum(X) Int64GetDatum(X) */
#[inline(always)]
fn NumericAbbrevGetDatum(X: int64) -> Datum {
    Int64GetDatum(X)
}
/* #define DatumGetNumericAbbrev(X) DatumGetInt64(X) */
#[inline(always)]
fn DatumGetNumericAbbrev(X: Datum) -> int64 {
    DatumGetInt64(X)
}
/* #define NUMERIC_ABBREV_NAN		 NumericAbbrevGetDatum(PG_INT64_MIN) */
#[inline(always)]
fn NUMERIC_ABBREV_NAN() -> Datum {
    NumericAbbrevGetDatum(PG_INT64_MIN)
}
/* #define NUMERIC_ABBREV_PINF		 NumericAbbrevGetDatum(-PG_INT64_MAX) */
#[inline(always)]
fn NUMERIC_ABBREV_PINF() -> Datum {
    NumericAbbrevGetDatum(-PG_INT64_MAX)
}
/* #define NUMERIC_ABBREV_NINF		 NumericAbbrevGetDatum(PG_INT64_MAX) */
#[inline(always)]
fn NUMERIC_ABBREV_NINF() -> Datum {
    NumericAbbrevGetDatum(PG_INT64_MAX)
}

/* ----------
 * Some preinitialized constants
 * ----------
 */
/*
 * The C casts away the const of the digit arrays to store them in "digits";
 * nothing writes through those pointers (buf is NULL), so the arrays stay
 * read-only statics here too.
 */
static const_zero_data: [NumericDigit; 1] = [0];
static const_zero: NumericVar = NumericVar {
    ndigits: 0,
    weight: 0,
    sign: NUMERIC_POS,
    dscale: 0,
    buf: null_mut(),
    digits: const_zero_data.as_ptr() as *mut NumericDigit,
};

static const_one_data: [NumericDigit; 1] = [1];
static const_one: NumericVar = NumericVar {
    ndigits: 1,
    weight: 0,
    sign: NUMERIC_POS,
    dscale: 0,
    buf: null_mut(),
    digits: const_one_data.as_ptr() as *mut NumericDigit,
};

static const_minus_one: NumericVar = NumericVar {
    ndigits: 1,
    weight: 0,
    sign: NUMERIC_NEG,
    dscale: 0,
    buf: null_mut(),
    digits: const_one_data.as_ptr() as *mut NumericDigit,
};

static const_two_data: [NumericDigit; 1] = [2];
static const_two: NumericVar = NumericVar {
    ndigits: 1,
    weight: 0,
    sign: NUMERIC_POS,
    dscale: 0,
    buf: null_mut(),
    digits: const_two_data.as_ptr() as *mut NumericDigit,
};

/*
 * #if DEC_DIGITS == 4
 * static const NumericDigit const_zero_point_nine_data[1] = {9000};
 * #elif DEC_DIGITS == 2
 * static const NumericDigit const_zero_point_nine_data[1] = {90};
 * #elif DEC_DIGITS == 1
 * static const NumericDigit const_zero_point_nine_data[1] = {9};
 * #endif
 *
 * The DEC_DIGITS == 4 branch, the one compiled (see NBASE above).
 */
static const_zero_point_nine_data: [NumericDigit; 1] = [9000];
static const_zero_point_nine: NumericVar = NumericVar {
    ndigits: 1,
    weight: -1,
    sign: NUMERIC_POS,
    dscale: 1,
    buf: null_mut(),
    digits: const_zero_point_nine_data.as_ptr() as *mut NumericDigit,
};

/*
 * #if DEC_DIGITS == 4
 * static const NumericDigit const_one_point_one_data[2] = {1, 1000};
 * #elif DEC_DIGITS == 2
 * static const NumericDigit const_one_point_one_data[2] = {1, 10};
 * #elif DEC_DIGITS == 1
 * static const NumericDigit const_one_point_one_data[2] = {1, 1};
 * #endif
 *
 * The DEC_DIGITS == 4 branch, the one compiled.
 */
static const_one_point_one_data: [NumericDigit; 2] = [1, 1000];
static const_one_point_one: NumericVar = NumericVar {
    ndigits: 2,
    weight: 0,
    sign: NUMERIC_POS,
    dscale: 1,
    buf: null_mut(),
    digits: const_one_point_one_data.as_ptr() as *mut NumericDigit,
};

static const_nan: NumericVar = NumericVar {
    ndigits: 0,
    weight: 0,
    sign: NUMERIC_NAN,
    dscale: 0,
    buf: null_mut(),
    digits: null_mut(),
};

static const_pinf: NumericVar = NumericVar {
    ndigits: 0,
    weight: 0,
    sign: NUMERIC_PINF,
    dscale: 0,
    buf: null_mut(),
    digits: null_mut(),
};

static const_ninf: NumericVar = NumericVar {
    ndigits: 0,
    weight: 0,
    sign: NUMERIC_NINF,
    dscale: 0,
    buf: null_mut(),
    digits: null_mut(),
};

/* #if DEC_DIGITS == 4 */
static round_powers: [c_int; 4] = [0, 1000, 100, 10];
/* #endif */

/*
 * The "#if DEC_DIGITS == ..." choices above carry only the DEC_DIGITS == 4
 * branch; this fails the build if DEC_DIGITS is changed without them.
 */
const _: () = assert!(DEC_DIGITS == 4);

/* ----------
 * Local functions
 * ----------
 */

/*
 * #ifdef NUMERIC_DEBUG
 * static void dump_numeric(const char *str, Numeric num);
 * static void dump_var(const char *str, NumericVar *var);
 * #else
 * #define dump_numeric(s,n)
 * #define dump_var(s,v)
 * #endif
 *
 * Under cfg(NUMERIC_DEBUG) the real functions are defined further down the
 * file (the debug support section); otherwise these empty twins stand in for
 * the empty macros.
 */
#[cfg(not(NUMERIC_DEBUG))]
#[inline(always)]
fn dump_numeric(_s: *const c_char, _n: Numeric) {}
#[cfg(not(NUMERIC_DEBUG))]
#[allow(dead_code)] /* the C never calls dump_var() */
#[inline(always)]
fn dump_var(_s: *const c_char, _v: *mut NumericVar) {}

/*
 * #define digitbuf_alloc(ndigits)  \
 *	((NumericDigit *) palloc((ndigits) * sizeof(NumericDigit)))
 *
 * Every caller passes an int, which the multiplication converts to size_t.
 */
#[inline(always)]
unsafe fn digitbuf_alloc(ndigits: c_int) -> *mut NumericDigit {
    palloc((ndigits as Size).wrapping_mul(size_of::<NumericDigit>())) as *mut NumericDigit
}

/*
 * #define digitbuf_free(buf)	\
 *	do { \
 *		 if ((buf) != NULL) \
 *			 pfree(buf); \
 *	} while (0)
 */
#[inline(always)]
unsafe fn digitbuf_free(buf: *mut NumericDigit) {
    if !buf.is_null() {
        pfree(buf as *mut c_void);
    }
}

/* #define init_var(v)		memset(v, 0, sizeof(NumericVar)) */
#[inline(always)]
unsafe fn init_var(v: *mut NumericVar) {
    memset(v as *mut c_void, 0, size_of::<NumericVar>());
}

/*
 * #define NUMERIC_DIGITS(num) (NUMERIC_HEADER_IS_SHORT(num) ? \
 *	(num)->choice.n_short.n_data : (num)->choice.n_long.n_data)
 */
#[inline(always)]
unsafe fn NUMERIC_DIGITS(num: Numeric) -> *mut NumericDigit {
    if NUMERIC_HEADER_IS_SHORT(num) {
        (&raw mut (*num).choice.n_short.n_data) as *mut NumericDigit
    } else {
        (&raw mut (*num).choice.n_long.n_data) as *mut NumericDigit
    }
}

/*
 * #define NUMERIC_NDIGITS(num) \
 *	((VARSIZE(num) - NUMERIC_HEADER_SIZE(num)) / sizeof(NumericDigit))
 *
 * Computed in size_t.
 */
#[inline(always)]
unsafe fn NUMERIC_NDIGITS(num: Numeric) -> Size {
    VARSIZE(num).wrapping_sub(NUMERIC_HEADER_SIZE(num)) / size_of::<NumericDigit>()
}

/*
 * #define NUMERIC_CAN_BE_SHORT(scale,weight) \
 *	((scale) <= NUMERIC_SHORT_DSCALE_MAX && \
 *	(weight) <= NUMERIC_SHORT_WEIGHT_MAX && \
 *	(weight) >= NUMERIC_SHORT_WEIGHT_MIN)
 *
 * Every caller passes two ints.
 */
#[inline(always)]
fn NUMERIC_CAN_BE_SHORT(scale: c_int, weight: c_int) -> bool {
    scale <= NUMERIC_SHORT_DSCALE_MAX
        && weight <= NUMERIC_SHORT_WEIGHT_MAX
        && weight >= NUMERIC_SHORT_WEIGHT_MIN
}

/*
 * PERF: isdigit() without the call into the C library.  Every locale's
 * "digit" class is exactly the characters '0' to '9' (POSIX, LC_CTYPE: "only
 * the digits 0, 1, 2, 3, 4, 5, 6, 7, 8 and 9 shall be included"), so for an
 * unsigned char value this returns nonzero exactly when isdigit() does.
 */
#[inline(always)]
fn pg_isdigit_ascii(c: c_int) -> c_int {
    ((c as c_uint).wrapping_sub(b'0' as c_uint) < 10) as c_int
}

/*
 * PERF: copy_small() -
 *
 *	memcpy() for the few bytes of a numeric's digits or of a short
 *	argument.  19.0 calls memcpy() (make_result_safe, detoast_attr); a call
 *	into the library for 2 to 30 bytes costs more than the copy.  Up to 32
 *	bytes are copied as two overlapping loads and stores of a power-of-two
 *	width (unaligned, so on every platform), which writes exactly bytes 0
 *	to n-1 of dst with the bytes of src; longer copies still call memcpy.
 *	The source and destination must not overlap, as for memcpy().
 */
#[inline(always)]
unsafe fn copy_small(dst: *mut u8, src: *const u8, n: usize) {
    use core::ptr::{read_unaligned as rd, write_unaligned as wr};
    if n >= 8 {
        if n <= 16 {
            let a = rd(src as *const u64);
            let b = rd(src.add(n - 8) as *const u64);
            wr(dst as *mut u64, a);
            wr(dst.add(n - 8) as *mut u64, b);
        } else if n <= 32 {
            let a = rd(src as *const [u64; 2]);
            let b = rd(src.add(n - 16) as *const [u64; 2]);
            wr(dst as *mut [u64; 2], a);
            wr(dst.add(n - 16) as *mut [u64; 2], b);
        } else {
            memcpy(dst as *mut c_void, src as *const c_void, n);
        }
    } else if n >= 4 {
        let a = rd(src as *const u32);
        let b = rd(src.add(n - 4) as *const u32);
        wr(dst as *mut u32, a);
        wr(dst.add(n - 4) as *mut u32, b);
    } else if n >= 2 {
        let a = rd(src as *const u16);
        let b = rd(src.add(n - 2) as *const u16);
        wr(dst as *mut u16, a);
        wr(dst.add(n - 2) as *mut u16, b);
    } else if n == 1 {
        *dst = *src;
    }
}

/*
 * PERF: a stack buffer for one numeric argument, see numeric_arg_local().
 * A short-header (1-byte) varlena is at most 0x7F bytes long, header
 * included, so its 4-byte-header form is at most 4 + 126 bytes.
 */
#[repr(C, align(8))]
struct NumericArgBuf(MaybeUninit<[u8; 136]>);

impl NumericArgBuf {
    #[inline(always)]
    const fn new() -> Self {
        NumericArgBuf(MaybeUninit::uninit())
    }
}

/*
 * PERF: numeric_arg_local() -
 *
 *	PG_GETARG_NUMERIC() for a function that neither returns its argument
 *	nor keeps a pointer to it past its return.  19.0's PG_GETARG_NUMERIC()
 *	is pg_detoast_datum(), which for a short-header inline datum (nearly
 *	every numeric read from a table) pallocs VARSIZE_ANY_EXHDR + 4 bytes and
 *	copies the datum there with a 4-byte header (heap_tuple_untoast_attr ->
 *	detoast_attr, the VARATT_IS_SHORT branch).  This builds exactly the same
 *	bytes in the caller's stack buffer instead: no palloc, no function
 *	calls.  A 4-byte-header uncompressed datum is returned as is, as
 *	pg_detoast_datum() does; compressed and external datums still go
 *	through pg_detoast_datum().  The copy only lives as long as the
 *	caller's frame, which is why the caller must not let it escape.
 */
#[inline(always)]
unsafe fn numeric_arg_local(
    fcinfo: FunctionCallInfo,
    n: usize,
    buf: *mut NumericArgBuf,
) -> Numeric {
    let datum: *mut varlena = DatumGetPointer(PG_GETARG_DATUM(fcinfo, n)) as *mut varlena;

    if VARATT_IS_4B_U(datum) {
        return datum as Numeric;
    }
    if VARATT_IS_1B(datum) && !VARATT_IS_1B_E(datum) {
        /* detoast_attr(): data_size = VARSIZE_SHORT(attr) - VARHDRSZ_SHORT */
        let data_size: Size = (VARSIZE_1B(datum) as Size).wrapping_sub(VARHDRSZ_SHORT);
        let dst: *mut u8 = buf as *mut u8;

        SET_VARSIZE(dst, data_size.wrapping_add(VARHDRSZ as Size));
        copy_small(
            dst.add(VARHDRSZ as usize),
            (datum as *const u8).add(VARHDRSZ_SHORT),
            data_size,
        );
        return dst as Numeric;
    }
    pg_detoast_datum(datum) as Numeric
}

/*
 * PERF: numeric_arg_escape() -
 *
 *	For a function that returns its argument: if numeric_arg_local() put
 *	the argument in the stack buffer, return a palloc'd copy of it, the
 *	same bytes in an allocation of the same size as 19.0's detoasted copy;
 *	otherwise the pointer itself, as 19.0 returns it.
 */
#[inline(always)]
unsafe fn numeric_arg_escape(num: Numeric, buf: *mut NumericArgBuf) -> Numeric {
    if num as *mut u8 == buf as *mut u8 {
        duplicate_numeric(num)
    } else {
        num
    }
}

/*
 * PERF: PG_FREE_IF_COPY() for an argument fetched by numeric_arg_local().
 * 19.0 pfrees the detoasted copy here; a copy in the stack buffer needs no
 * freeing.
 */
#[inline(always)]
unsafe fn numeric_arg_free(
    fcinfo: FunctionCallInfo,
    num: Numeric,
    n: usize,
    buf: *mut NumericArgBuf,
) {
    if num as *mut u8 != buf as *mut u8 {
        PG_FREE_IF_COPY(fcinfo, num, n);
    }
}

/*
 * PERF: scratch digit buffers.
 *
 * 19.0's add_abs(), sub_abs(), mul_var_short() and div_var_int() palloc a
 * digit buffer for their result; numeric_add/sub/mul/div then copy the
 * digits into the result Numeric (make_result_safe) and pfree the buffer
 * (free_var).  When the caller passes a scratch buffer on its stack that is
 * large enough, these functions put the digits there instead and leave
 * result->buf NULL, so that free_var() has nothing to free: the digits,
 * weight, sign and dscale computed are the same, only where the digits live
 * differs.  The caller must be done with the var before its frame ends.
 */
const NUMERIC_SCRATCH_DIGITS: usize = 64;

#[inline(always)]
unsafe fn scratch_digitbuf_alloc(
    ndigits: c_int,
    sbuf: *mut NumericDigit,
    slen: c_int,
) -> *mut NumericDigit {
    if ndigits <= slen {
        sbuf
    } else {
        digitbuf_alloc(ndigits)
    }
}

#[inline(always)]
fn scratch_buf_owner(res_buf: *mut NumericDigit, sbuf: *mut NumericDigit) -> *mut NumericDigit {
    if res_buf == sbuf { null_mut() } else { res_buf }
}

/*
 * PERF: small-operand fast path for numeric_add(), numeric_sub() and
 * numeric_mul().
 *
 * 19.0 detoasts both arguments (a palloc'd copy of each short-header
 * datum), unpacks them into NumericVars, computes the result digits in a
 * palloc'd buffer (add_abs/sub_abs/mul_var_short), strips leading and
 * trailing zeroes and copies the digits into a palloc'd result
 * (make_result_safe), then frees the scratch allocations.  The result
 * datum depends only on the exact value of the sum, difference or product
 * and on its dscale:
 *
 *  - add_var()/sub_var() compute the exact sum or difference (no
 *    rounding), with dscale = Max(dscale1, dscale2);
 *  - numeric_mul_safe() hands every pair whose shorter operand has 1 to 6
 *    digits to mul_var_short(), which computes the exact product with
 *    dscale = dscale1 + dscale2; a zero operand gives zero_var() with the
 *    same dscale; round_var() runs only if that dscale exceeds
 *    NUMERIC_DSCALE_MAX, which this path leaves to the slow path;
 *  - strip_var()/make_result_safe() remove leading and trailing zero
 *    digits, and a zero result gets weight 0 and the positive sign;
 *  - make_result_safe() chooses the short header exactly when
 *    NUMERIC_CAN_BE_SHORT(dscale, weight), and allocates
 *    header + 2 * ndigits bytes in CurrentMemoryContext.
 *
 * So for finite operands of at most four base-NBASE digits and small
 * weights, the value is computed here exactly in 64-bit integers (any
 * overflow falls back to the general code), and the result datum is built
 * byte for byte as make_result_safe() builds it, in one allocation of the
 * same size in the same context.  The arguments are read in place from
 * their short- or 4-byte-header form; compressed, external and special
 * (NaN, +/-Inf) values, and digits outside 0..NBASE-1, take the general
 * path, which still produces every error and every other result.
 */
struct SmallNumeric {
    neg: bool,
    dscale: c_int,
    /* value = mag * NBASE^exp */
    mag: u64,
    exp: c_int,
}

const SMALL_POW_NBASE: [u64; 5] = [1, 10000, 100000000, 1000000000000, 10000000000000000];

/*
 * PERF: the fields of a finite numeric argument, read in place from its
 * short- or 4-byte-header form, as NUMERIC_SIGN(), NUMERIC_WEIGHT(),
 * NUMERIC_DSCALE(), NUMERIC_DIGITS() and NUMERIC_NDIGITS() give them after
 * PG_GETARG_NUMERIC().  The digits may be unaligned.  False for a
 * compressed or external datum and for NaN and the infinities.
 */
struct NumericView {
    digits: *const u8,
    ndigits: usize,
    weight: c_int,
    dscale: c_int,
    neg: bool,
}

#[inline(always)]
unsafe fn numeric_view(d: Datum, out: &mut NumericView) -> bool {
    use core::ptr::read_unaligned as rd;
    let p: *const u8 = DatumGetPointer(d) as *const u8;
    let data: *const u8;
    let size: usize;

    if VARATT_IS_4B_U(p) {
        data = p.add(VARHDRSZ as usize);
        size = (VARSIZE_4B(p) as usize).wrapping_sub(VARHDRSZ as usize);
    } else if VARATT_IS_1B(p) && !VARATT_IS_1B_E(p) {
        data = p.add(VARHDRSZ_SHORT);
        size = (VARSIZE_1B(p) as usize).wrapping_sub(VARHDRSZ_SHORT);
    } else {
        return false;
    }
    if size < 2 || size > 0x3FFF_FFFF {
        return false;
    }
    let h: c_int = rd(data as *const uint16) as c_int;
    if (h & NUMERIC_SIGN_MASK) == NUMERIC_SHORT {
        out.digits = data.add(2);
        out.ndigits = (size - 2) / 2;
        out.dscale = (h & NUMERIC_SHORT_DSCALE_MASK) >> NUMERIC_SHORT_DSCALE_SHIFT;
        out.weight = (if (h & NUMERIC_SHORT_WEIGHT_SIGN_MASK) != 0 {
            !NUMERIC_SHORT_WEIGHT_MASK
        } else {
            0
        }) | (h & NUMERIC_SHORT_WEIGHT_MASK);
        out.neg = (h & NUMERIC_SHORT_SIGN_MASK) != 0;
    } else if (h & NUMERIC_SHORT) == 0 {
        if size < 4 {
            return false;
        }
        out.digits = data.add(4);
        out.ndigits = (size - 4) / 2;
        out.dscale = h & NUMERIC_DSCALE_MASK;
        out.weight = rd(data.add(2) as *const int16) as c_int;
        out.neg = (h & NUMERIC_SIGN_MASK) == NUMERIC_NEG;
    } else {
        /* NaN or an infinity */
        return false;
    }
    true
}

/* PERF: see SmallNumeric; false means "take the general path" */
#[inline(always)]
unsafe fn small_numeric_read(d: Datum, out: &mut SmallNumeric) -> bool {
    use core::ptr::read_unaligned as rd;
    let mut v = NumericView {
        digits: null(),
        ndigits: 0,
        weight: 0,
        dscale: 0,
        neg: false,
    };
    if !numeric_view(d, &mut v) {
        return false;
    }
    let n: usize = v.ndigits;
    if n > 4 || !(-16..=16).contains(&v.weight) {
        return false;
    }
    let mut mag: u64 = 0;
    let mut i: usize = 0;
    while i < n {
        let dig: u16 = rd(v.digits.add(2 * i) as *const u16);
        if dig >= NBASE as u16 {
            return false;
        }
        mag = mag * NBASE as u64 + dig as u64;
        i += 1;
    }
    /* a zero with digits (never built by make_result) compares by its sign */
    if mag == 0 && n > 0 {
        return false;
    }
    out.neg = v.neg;
    out.dscale = v.dscale;
    out.mag = mag;
    out.exp = v.weight - (n as c_int - 1);
    true
}

/* PERF: make_result_safe() for value = (neg ? -1 : 1) * mag * NBASE^exp */
#[inline(always)]
unsafe fn small_numeric_make(neg: bool, mut mag: u64, mut exp: c_int, dscale: c_int) -> Datum {
    let mut digs: [NumericDigit; 5] = [0; 5];
    let mut n: usize = 0;
    let mut weight: c_int = 0;
    let mut sign: c_int = if neg { NUMERIC_NEG } else { NUMERIC_POS };

    if mag == 0 {
        /* make_result_safe(): zero gets weight 0 and the positive sign */
        sign = NUMERIC_POS;
    } else {
        /* strip trailing zero digits, as strip_var() does */
        while mag.is_multiple_of(NBASE as u64) {
            mag /= NBASE as u64;
            exp += 1;
        }
        /* digits from the least significant; 5 suffice for a u64 */
        while mag != 0 {
            n += 1;
            digs[5 - n] = (mag % NBASE as u64) as NumericDigit;
            mag /= NBASE as u64;
        }
        weight = exp + n as c_int - 1;
    }

    let result: Numeric;
    let len: Size;
    if NUMERIC_CAN_BE_SHORT(dscale, weight) {
        len = NUMERIC_HDRSZ_SHORT + n * size_of::<NumericDigit>();
        result = palloc(len) as Numeric;
        SET_VARSIZE(result, len);
        (*result).choice.n_short.n_header = ((if sign == NUMERIC_NEG {
            NUMERIC_SHORT | NUMERIC_SHORT_SIGN_MASK
        } else {
            NUMERIC_SHORT
        }) | (dscale << NUMERIC_SHORT_DSCALE_SHIFT)
            | (if weight < 0 {
                NUMERIC_SHORT_WEIGHT_SIGN_MASK
            } else {
                0
            })
            | (weight & NUMERIC_SHORT_WEIGHT_MASK))
            as uint16;
    } else {
        len = NUMERIC_HDRSZ + n * size_of::<NumericDigit>();
        result = palloc(len) as Numeric;
        SET_VARSIZE(result, len);
        (*result).choice.n_long.n_sign_dscale = (sign | (dscale & NUMERIC_DSCALE_MASK)) as uint16;
        (*result).choice.n_long.n_weight = weight as int16;
    }
    if n > 0 {
        copy_small(
            NUMERIC_DIGITS(result) as *mut u8,
            digs.as_ptr().add(5 - n) as *const u8,
            n * size_of::<NumericDigit>(),
        );
    }
    NumericGetDatum(result as pg_sys::Numeric)
}

/* PERF: the sum (or with negate2 the difference) of two small numerics */
#[inline(always)]
unsafe fn small_numeric_addsub(d1: Datum, d2: Datum, negate2: bool) -> Option<Datum> {
    let mut x = SmallNumeric {
        neg: false,
        dscale: 0,
        mag: 0,
        exp: 0,
    };
    let mut y = SmallNumeric {
        neg: false,
        dscale: 0,
        mag: 0,
        exp: 0,
    };
    if !small_numeric_read(d1, &mut x) || !small_numeric_read(d2, &mut y) {
        return None;
    }
    let exp: c_int = Min(x.exp, y.exp);
    let s1: usize = (x.exp - exp) as usize;
    let s2: usize = (y.exp - exp) as usize;
    if s1 > 4 || s2 > 4 {
        return None;
    }
    let a: u64 = x.mag.checked_mul(SMALL_POW_NBASE[s1])?;
    let b: u64 = y.mag.checked_mul(SMALL_POW_NBASE[s2])?;
    if a > i64::MAX as u64 || b > i64::MAX as u64 {
        return None;
    }
    let a: i64 = if x.neg { -(a as i64) } else { a as i64 };
    let b: i64 = if y.neg != negate2 {
        -(b as i64)
    } else {
        b as i64
    };
    let r: i64 = a.checked_add(b)?;
    Some(small_numeric_make(
        r < 0,
        r.unsigned_abs(),
        exp,
        Max(x.dscale, y.dscale),
    ))
}

/* PERF: the product of two small numerics */
#[inline(always)]
unsafe fn small_numeric_mul(d1: Datum, d2: Datum) -> Option<Datum> {
    let mut x = SmallNumeric {
        neg: false,
        dscale: 0,
        mag: 0,
        exp: 0,
    };
    let mut y = SmallNumeric {
        neg: false,
        dscale: 0,
        mag: 0,
        exp: 0,
    };
    if !small_numeric_read(d1, &mut x) || !small_numeric_read(d2, &mut y) {
        return None;
    }
    let dscale: c_int = x.dscale + y.dscale;
    if dscale > NUMERIC_DSCALE_MAX {
        return None;
    }
    let r: u64 = x.mag.checked_mul(y.mag)?;
    Some(small_numeric_make(x.neg != y.neg, r, x.exp + y.exp, dscale))
}

/*
 * PERF: cmp_numerics() for two small finite numerics: the sign of
 * x - y, computed exactly.  cmp_numerics() -> cmp_var_common() compares
 * finite values by their exact value (a zero, which make_result_safe()
 * always gives no digits and the positive sign, equals every other zero;
 * small_numeric_read() leaves a zero with digits to the general path).
 */
#[inline(always)]
unsafe fn small_numeric_cmp(d1: Datum, d2: Datum) -> Option<c_int> {
    let mut x = SmallNumeric {
        neg: false,
        dscale: 0,
        mag: 0,
        exp: 0,
    };
    let mut y = SmallNumeric {
        neg: false,
        dscale: 0,
        mag: 0,
        exp: 0,
    };
    if !small_numeric_read(d1, &mut x) || !small_numeric_read(d2, &mut y) {
        return None;
    }
    let exp: c_int = Min(x.exp, y.exp);
    let s1: usize = (x.exp - exp) as usize;
    let s2: usize = (y.exp - exp) as usize;
    if s1 > 4 || s2 > 4 {
        return None;
    }
    let a: u64 = x.mag.checked_mul(SMALL_POW_NBASE[s1])?;
    let b: u64 = y.mag.checked_mul(SMALL_POW_NBASE[s2])?;
    if a > i64::MAX as u64 || b > i64::MAX as u64 {
        return None;
    }
    let a: i64 = if x.neg { -(a as i64) } else { a as i64 };
    let b: i64 = if y.neg { -(b as i64) } else { b as i64 };
    Some(if a > b {
        1
    } else if a < b {
        -1
    } else {
        0
    })
}
/*
 * The C declares the file's static functions here, before their
 * definitions.  Rust needs no forward declarations.
 */

/* ----------------------------------------------------------------------
 *
 * Input-, output- and rounding-functions
 *
 * ----------------------------------------------------------------------
 */

/*
 * numeric_in() -
 *
 *	Input function for numeric data type
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_in(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(numeric_in);
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    #[cfg(NOT_USED)]
    let typelem: Oid = PG_GETARG_OID(fcinfo, 1);
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 2);
    let escontext: *mut Node = (*fcinfo).context;
    let res: Numeric;
    let mut cp: *const c_char;
    let numstart: *const c_char;
    let mut sign: c_int;

    /* each "goto invalid_syntax" is a "break 'invalid_syntax" */
    'invalid_syntax: {
        /* Skip leading spaces */
        cp = str;
        while *cp != 0 {
            if isspace(*cp as c_uchar as c_int) == 0 {
                break;
            }
            cp = cp.add(1);
        }

        /*
         * Process the number's sign. This duplicates logic in set_var_from_str(),
         * but it's worth doing here, since it simplifies the handling of
         * infinities and non-decimal integers.
         */
        numstart = cp;
        sign = NUMERIC_POS;

        if *cp == b'+' as c_char {
            cp = cp.add(1);
        } else if *cp == b'-' as c_char {
            sign = NUMERIC_NEG;
            cp = cp.add(1);
        }

        /*
         * Check for NaN and infinities.  We recognize the same strings allowed by
         * float8in().
         *
         * Since all other legal inputs have a digit or a decimal point after the
         * sign, we need only check for NaN/infinity if that's not the case.
         */
        if pg_isdigit_ascii(*cp as c_uchar as c_int) == 0 && *cp != b'.' as c_char {
            /*
             * The number must be NaN or infinity; anything else can only be a
             * syntax error. Note that NaN mustn't have a sign.
             */
            if pg_strncasecmp(numstart, c"NaN".as_ptr(), 3) == 0 {
                res = make_result(&raw const const_nan);
                cp = numstart.add(3);
            } else if pg_strncasecmp(cp, c"Infinity".as_ptr(), 8) == 0 {
                res = make_result(if sign == NUMERIC_POS {
                    &raw const const_pinf
                } else {
                    &raw const const_ninf
                });
                cp = cp.add(8);
            } else if pg_strncasecmp(cp, c"inf".as_ptr(), 3) == 0 {
                res = make_result(if sign == NUMERIC_POS {
                    &raw const const_pinf
                } else {
                    &raw const const_ninf
                });
                cp = cp.add(3);
            } else {
                break 'invalid_syntax;
            }

            /*
             * Check for trailing junk; there should be nothing left but spaces.
             *
             * We intentionally do this check before applying the typmod because
             * we would like to throw any trailing-junk syntax error before any
             * semantic error resulting from apply_typmod_special().
             */
            while *cp != 0 {
                if isspace(*cp as c_uchar as c_int) == 0 {
                    break 'invalid_syntax;
                }
                cp = cp.add(1);
            }

            if !apply_typmod_special(res, typmod, escontext) {
                PG_RETURN_NULL!(fcinfo);
            }
        } else {
            /*
             * We have a normal numeric value, which may be a non-decimal integer
             * or a regular decimal number.
             */
            let mut value: NumericVar = zeroed(); /* uninitialized in the C */
            let base: c_int;

            init_var(&raw mut value);

            /*
             * Determine the number's base by looking for a non-decimal prefix
             * indicator ("0x", "0o", or "0b").
             */
            if *cp.add(0) == b'0' as c_char {
                /* the char is compared as an unsigned byte; equality is the same */
                match *cp.add(1) as c_uchar {
                    b'x' | b'X' => {
                        base = 16;
                    }
                    b'o' | b'O' => {
                        base = 8;
                    }
                    b'b' | b'B' => {
                        base = 2;
                    }
                    _ => {
                        base = 10;
                    }
                }
            } else {
                base = 10;
            }

            /* Parse the rest of the number and apply the sign */
            if base == 10 {
                if !set_var_from_str(str, cp, &raw mut value, &raw mut cp, escontext) {
                    PG_RETURN_NULL!(fcinfo);
                }
                value.sign = sign;
            } else {
                if !set_var_from_non_decimal_integer_str(
                    str,
                    cp.add(2),
                    sign,
                    base,
                    &raw mut value,
                    &raw mut cp,
                    escontext,
                ) {
                    PG_RETURN_NULL!(fcinfo);
                }
            }

            /*
             * Should be nothing left but spaces. As above, throw any typmod error
             * after finishing syntax check.
             */
            while *cp != 0 {
                if isspace(*cp as c_uchar as c_int) == 0 {
                    break 'invalid_syntax;
                }
                cp = cp.add(1);
            }

            if !apply_typmod(&raw mut value, typmod, escontext) {
                PG_RETURN_NULL!(fcinfo);
            }

            res = make_result_safe(&raw const value, escontext);

            free_var(&raw mut value);
        }

        return NumericGetDatum(res as pg_sys::Numeric);
    }

    /* invalid_syntax: */
    ereturn!(
        escontext,
        0 as Datum,
        errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
        errmsg!(
            "invalid input syntax for type %s: \"%s\"",
            c"numeric".as_ptr(),
            str
        )
    );
}

/*
 * numeric_out() -
 *
 *	Output function for numeric data type
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_out(fcinfo: FunctionCallInfo) -> Datum {
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let mut x: NumericVar = zeroed(); /* uninitialized in the C */
    let str: *mut c_char;

    /*
     * Handle NaN and infinities
     */
    if NUMERIC_IS_SPECIAL(num) {
        if NUMERIC_IS_PINF(num) {
            return CStringGetDatum(pstrdup(c"Infinity".as_ptr()));
        } else if NUMERIC_IS_NINF(num) {
            return CStringGetDatum(pstrdup(c"-Infinity".as_ptr()));
        } else {
            return CStringGetDatum(pstrdup(c"NaN".as_ptr()));
        }
    }

    /*
     * Get the number in the variable format.
     */
    init_var_from_num(num, &raw mut x);

    str = get_str_from_var(&raw const x);

    CStringGetDatum(str)
}

/*
 * numeric_is_nan() -
 *
 *	Is Numeric value a NaN?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_is_nan(num: pg_sys::Numeric) -> bool {
    let num: Numeric = num as Numeric;

    NUMERIC_IS_NAN(num)
}

/*
 * numeric_is_inf() -
 *
 *	Is Numeric value an infinity?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_is_inf(num: pg_sys::Numeric) -> bool {
    let num: Numeric = num as Numeric;

    NUMERIC_IS_INF(num)
}

/*
 * numeric_is_integral() -
 *
 *	Is Numeric value integral?
 */
unsafe fn numeric_is_integral(num: Numeric) -> bool {
    let mut arg: NumericVar = zeroed(); /* uninitialized in the C */

    /* Reject NaN, but infinities are considered integral */
    if NUMERIC_IS_SPECIAL(num) {
        if NUMERIC_IS_NAN(num) {
            return false;
        }
        return true;
    }

    /* Integral if there are no digits to the right of the decimal point */
    init_var_from_num(num, &raw mut arg);

    arg.ndigits == 0 || arg.ndigits <= arg.weight.wrapping_add(1)
}

/*
 * make_numeric_typmod() -
 *
 *	Pack numeric precision and scale values into a typmod.  The upper 16 bits
 *	are used for the precision (though actually not all these bits are needed,
 *	since the maximum allowed precision is 1000).  The lower 16 bits are for
 *	the scale, but since the scale is constrained to the range [-1000, 1000],
 *	we use just the lower 11 of those 16 bits, and leave the remaining 5 bits
 *	unset, for possible future use.
 *
 *	For purely historical reasons VARHDRSZ is then added to the result, thus
 *	the unused space in the upper 16 bits is not all as freely available as it
 *	might seem.  (We can't let the result overflow to a negative int32, as
 *	other parts of the system would interpret that as not-a-valid-typmod.)
 */
#[inline]
fn make_numeric_typmod(precision: c_int, scale: c_int) -> int32 {
    ((precision << 16) | (scale & 0x7ff)).wrapping_add(VARHDRSZ)
}

/*
 * Because of the offset, valid numeric typmods are at least VARHDRSZ
 */
#[inline]
fn is_valid_numeric_typmod(typmod: int32) -> bool {
    typmod >= VARHDRSZ as int32
}

/*
 * numeric_typmod_precision() -
 *
 *	Extract the precision from a numeric typmod --- see make_numeric_typmod().
 */
#[inline]
fn numeric_typmod_precision(typmod: int32) -> c_int {
    (typmod.wrapping_sub(VARHDRSZ) >> 16) & 0xffff
}

/*
 * numeric_typmod_scale() -
 *
 *	Extract the scale from a numeric typmod --- see make_numeric_typmod().
 *
 *	Note that the scale may be negative, so we must do sign extension when
 *	unpacking it.  We do this using the bit hack (x^1024)-1024, which sign
 *	extends an 11-bit two's complement number x.
 */
#[inline]
fn numeric_typmod_scale(typmod: int32) -> c_int {
    ((typmod.wrapping_sub(VARHDRSZ) & 0x7ff) ^ 1024) - 1024
}

/*
 * numeric_maximum_size() -
 *
 *	Maximum size of a numeric with given typmod, or -1 if unlimited/unknown.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_maximum_size(typmod: int32) -> int32 {
    let precision: c_int;
    let numeric_digits: c_int;

    if !is_valid_numeric_typmod(typmod) {
        return -1;
    }

    /* precision (ie, max # of digits) is in upper bits of typmod */
    precision = numeric_typmod_precision(typmod);

    /*
     * This formula computes the maximum number of NumericDigits we could need
     * in order to store the specified number of decimal digits. Because the
     * weight is stored as a number of NumericDigits rather than a number of
     * decimal digits, it's possible that the first NumericDigit will contain
     * only a single decimal digit.  Thus, the first two decimal digits can
     * require two NumericDigits to store, but it isn't until we reach
     * DEC_DIGITS + 2 decimal digits that we potentially need a third
     * NumericDigit.
     */
    numeric_digits = (precision + 2 * (DEC_DIGITS - 1)) / DEC_DIGITS;

    /*
     * In most cases, the size of a numeric will be smaller than the value
     * computed below, because the varlena header will typically get toasted
     * down to a single byte before being stored on disk, and it may also be
     * possible to use a short numeric header.  But our job here is to compute
     * the worst case.
     */
    /* computed in size_t, converted to the int32 result */
    (NUMERIC_HDRSZ + (numeric_digits as Size * size_of::<NumericDigit>())) as int32
}

/*
 * numeric_out_sci() -
 *
 *	Output function for numeric data type in scientific notation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_out_sci(num: pg_sys::Numeric, scale: c_int) -> *mut c_char {
    let num: Numeric = num as Numeric;
    let mut x: NumericVar = zeroed(); /* uninitialized in the C */
    let str: *mut c_char;

    /*
     * Handle NaN and infinities
     */
    if NUMERIC_IS_SPECIAL(num) {
        if NUMERIC_IS_PINF(num) {
            return pstrdup(c"Infinity".as_ptr());
        } else if NUMERIC_IS_NINF(num) {
            return pstrdup(c"-Infinity".as_ptr());
        } else {
            return pstrdup(c"NaN".as_ptr());
        }
    }

    init_var_from_num(num, &raw mut x);

    str = get_str_from_var_sci(&raw const x, scale);

    str
}

/*
 * numeric_normalize() -
 *
 *	Output function for numeric data type, suppressing insignificant trailing
 *	zeroes and then any trailing decimal point.  The intent of this is to
 *	produce strings that are equal if and only if the input numeric values
 *	compare equal.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_normalize(num: pg_sys::Numeric) -> *mut c_char {
    let num: Numeric = num as Numeric;
    let mut x: NumericVar = zeroed(); /* uninitialized in the C */
    let str: *mut c_char;
    let mut last: c_int;

    /*
     * Handle NaN and infinities
     */
    if NUMERIC_IS_SPECIAL(num) {
        if NUMERIC_IS_PINF(num) {
            return pstrdup(c"Infinity".as_ptr());
        } else if NUMERIC_IS_NINF(num) {
            return pstrdup(c"-Infinity".as_ptr());
        } else {
            return pstrdup(c"NaN".as_ptr());
        }
    }

    init_var_from_num(num, &raw mut x);

    str = get_str_from_var(&raw const x);

    /* If there's no decimal point, there's certainly nothing to remove. */
    if !strchr(str, b'.' as c_int).is_null() {
        /*
         * Back up over trailing fractional zeroes.  Since there is a decimal
         * point, this loop will terminate safely.
         */
        /* size_t, converted to int */
        last = strlen(str).wrapping_sub(1) as c_int;
        while *str.offset(last as isize) == b'0' as c_char {
            last -= 1;
        }

        /* We want to get rid of the decimal point too, if it's now last. */
        if *str.offset(last as isize) == b'.' as c_char {
            last -= 1;
        }

        /* Delete whatever we backed up over. */
        *str.offset((last + 1) as isize) = b'\0' as c_char;
    }

    str
}

/*
 *		numeric_recv			- converts external binary format to numeric
 *
 * External format is a sequence of int16's:
 * ndigits, weight, sign, dscale, NumericDigits.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_recv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(numeric_recv);
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;

    #[cfg(NOT_USED)]
    let typelem: Oid = PG_GETARG_OID(fcinfo, 1);
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 2);
    let mut value: NumericVar = zeroed(); /* uninitialized in the C */
    let res: Numeric;
    let len: c_int;
    let mut i: c_int;

    init_var(&raw mut value);

    len = pq_getmsgint(buf, size_of::<uint16>() as c_int) as uint16 as c_int;

    alloc_var(&raw mut value, len);

    value.weight = pq_getmsgint(buf, size_of::<int16>() as c_int) as int16 as c_int;
    /* we allow any int16 for weight --- OK? */

    value.sign = pq_getmsgint(buf, size_of::<uint16>() as c_int) as uint16 as c_int;
    if !(value.sign == NUMERIC_POS
        || value.sign == NUMERIC_NEG
        || value.sign == NUMERIC_NAN
        || value.sign == NUMERIC_PINF
        || value.sign == NUMERIC_NINF)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
            errmsg!("invalid sign in external \"numeric\" value")
        );
    }

    value.dscale = pq_getmsgint(buf, size_of::<uint16>() as c_int) as uint16 as c_int;
    if (value.dscale & NUMERIC_DSCALE_MASK) != value.dscale {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
            errmsg!("invalid scale in external \"numeric\" value")
        );
    }

    i = 0;
    while i < len {
        /* the unsigned int is converted to int16 */
        let d: NumericDigit = pq_getmsgint(buf, size_of::<NumericDigit>() as c_int) as NumericDigit;

        if d < 0 || d as c_int >= NBASE {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
                errmsg!("invalid digit in external \"numeric\" value")
            );
        }
        *value.digits.offset(i as isize) = d;
        i += 1;
    }

    /*
     * If the given dscale would hide any digits, truncate those digits away.
     * We could alternatively throw an error, but that would take a bunch of
     * extra code (about as much as trunc_var involves), and it might cause
     * client compatibility issues.  Be careful not to apply trunc_var to
     * special values, as it could do the wrong thing; we don't need it
     * anyway, since make_result will ignore all but the sign field.
     *
     * After doing that, be sure to check the typmod restriction.
     */
    if value.sign == NUMERIC_POS || value.sign == NUMERIC_NEG {
        trunc_var(&raw mut value, value.dscale);

        let _ = apply_typmod(&raw mut value, typmod, null_mut());

        res = make_result(&raw const value);
    } else {
        /* apply_typmod_special wants us to make the Numeric first */
        res = make_result(&raw const value);

        let _ = apply_typmod_special(res, typmod, null_mut());
    }

    free_var(&raw mut value);

    NumericGetDatum(res as pg_sys::Numeric)
}

/*
 *		numeric_send			- converts numeric to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_send(fcinfo: FunctionCallInfo) -> Datum {
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let mut x: NumericVar = zeroed(); /* uninitialized in the C */
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let mut i: c_int;

    init_var_from_num(num, &raw mut x);

    pq_begintypsend(buf.as_mut_ptr());

    /* each int is converted to the uint16 parameter */
    pq_sendint16(buf.as_mut_ptr(), x.ndigits as uint16);
    pq_sendint16(buf.as_mut_ptr(), x.weight as uint16);
    pq_sendint16(buf.as_mut_ptr(), x.sign as uint16);
    pq_sendint16(buf.as_mut_ptr(), x.dscale as uint16);
    i = 0;
    while i < x.ndigits {
        pq_sendint16(buf.as_mut_ptr(), *x.digits.offset(i as isize) as uint16);
        i += 1;
    }

    /* PG_RETURN_BYTEA_P() */
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*
 * numeric_support()
 *
 * Planner support function for the numeric() length coercion function.
 *
 * Flatten calls that solely represent increases in allowable precision.
 * Scale changes mutate every datum, so they are unoptimizable.  Some values,
 * e.g. 1E-1001, can only fit into an unconstrained numeric, so a change from
 * an unconstrained numeric to any constrained numeric is also unoptimizable.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_support(fcinfo: FunctionCallInfo) -> Datum {
    let rawreq: *mut Node = PG_GETARG_POINTER(fcinfo, 0) as *mut Node;
    let mut ret: *mut Node = null_mut();

    if IsA(rawreq, T_SupportRequestSimplify) {
        let req: *mut SupportRequestSimplify = rawreq as *mut SupportRequestSimplify;
        let expr: *mut FuncExpr = (*req).fcall;
        let typmod: *mut Node;

        Assert!(list_length((*expr).args) >= 2);

        typmod = *lsecond((*expr).args) as *mut Node;

        if IsA(typmod, T_Const) && !(*(typmod as *mut Const)).constisnull {
            let source: *mut Node = *linitial((*expr).args) as *mut Node;
            let old_typmod: int32 = exprTypmod(source);
            let new_typmod: int32 = DatumGetInt32((*(typmod as *mut Const)).constvalue);
            let old_scale: int32 = numeric_typmod_scale(old_typmod);
            let new_scale: int32 = numeric_typmod_scale(new_typmod);
            let old_precision: int32 = numeric_typmod_precision(old_typmod);
            let new_precision: int32 = numeric_typmod_precision(new_typmod);

            /*
             * If new_typmod is invalid, the destination is unconstrained;
             * that's always OK.  If old_typmod is valid, the source is
             * constrained, and we're OK if the scale is unchanged and the
             * precision is not decreasing.  See further notes in function
             * header comment.
             */
            if !is_valid_numeric_typmod(new_typmod)
                || (is_valid_numeric_typmod(old_typmod)
                    && new_scale == old_scale
                    && new_precision >= old_precision)
            {
                ret = relabel_to_typmod(source, new_typmod);
            }
        }
    }

    PointerGetDatum(ret)
}

/*
 * numeric() -
 *
 *	This is a special function called by the Postgres database system
 *	before a value is stored in a tuple's attribute. The precision and
 *	scale of the attribute have to be applied on the value.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric(fcinfo: FunctionCallInfo) -> Datum {
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 1);
    let new: Numeric;
    let precision: c_int;
    let scale: c_int;
    let ddigits: c_int;
    let maxdigits: c_int;
    let dscale: c_int;
    let mut var: NumericVar = zeroed(); /* uninitialized in the C */

    /*
     * Handle NaN and infinities: if apply_typmod_special doesn't complain,
     * just return a copy of the input.
     */
    if NUMERIC_IS_SPECIAL(num) {
        if !apply_typmod_special(num, typmod, (*fcinfo).context) {
            PG_RETURN_NULL!(fcinfo);
        }
        return NumericGetDatum(duplicate_numeric(num) as pg_sys::Numeric);
    }

    /*
     * If the value isn't a valid type modifier, simply return a copy of the
     * input value
     */
    if !is_valid_numeric_typmod(typmod) {
        return NumericGetDatum(duplicate_numeric(num) as pg_sys::Numeric);
    }

    /*
     * Get the precision and scale out of the typmod value
     */
    precision = numeric_typmod_precision(typmod);
    scale = numeric_typmod_scale(typmod);
    maxdigits = precision - scale;

    /* The target display scale is non-negative */
    dscale = Max(scale, 0);

    /*
     * If the number is certainly in bounds and due to the target scale no
     * rounding could be necessary, just make a copy of the input and modify
     * its scale fields, unless the larger scale forces us to abandon the
     * short representation.  (Note we assume the existing dscale is
     * honest...)
     */
    ddigits = (NUMERIC_WEIGHT(num) + 1) * DEC_DIGITS;
    if ddigits <= maxdigits
        && scale >= NUMERIC_DSCALE(num)
        && (NUMERIC_CAN_BE_SHORT(dscale, NUMERIC_WEIGHT(num)) || !NUMERIC_IS_SHORT(num))
    {
        new = duplicate_numeric(num);
        /* the int expressions are converted to the uint16 fields */
        if NUMERIC_IS_SHORT(num) {
            (*new).choice.n_short.n_header =
                (((*num).choice.n_short.n_header as c_int & !NUMERIC_SHORT_DSCALE_MASK)
                    | (dscale << NUMERIC_SHORT_DSCALE_SHIFT)) as uint16;
        } else {
            (*new).choice.n_long.n_sign_dscale =
                (NUMERIC_SIGN(new) | (dscale as uint16 as c_int & NUMERIC_DSCALE_MASK)) as uint16;
        }
        return NumericGetDatum(new as pg_sys::Numeric);
    }

    /*
     * We really need to fiddle with things - unpack the number into a
     * variable and let apply_typmod() do it.
     */
    init_var(&raw mut var);

    set_var_from_num(num, &raw mut var);
    if !apply_typmod(&raw mut var, typmod, (*fcinfo).context) {
        PG_RETURN_NULL!(fcinfo);
    }
    new = make_result_safe(&raw const var, (*fcinfo).context);

    free_var(&raw mut var);

    NumericGetDatum(new as pg_sys::Numeric)
}

/*
 * make_numeric_typmod_safe() -
 *
 *	Validate a numeric precision/scale and pack them into a typmod value,
 *	with soft error handling.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_numeric_typmod_safe(
    precision: int32,
    scale: int32,
    escontext: *mut Node,
) -> int32 {
    pg_func!(make_numeric_typmod_safe);
    if precision < 1 || precision > NUMERIC_MAX_PRECISION {
        ereturn!(
            escontext,
            -1,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "NUMERIC precision %d must be between 1 and %d",
                precision,
                NUMERIC_MAX_PRECISION
            )
        );
    }
    if scale < NUMERIC_MIN_SCALE || scale > NUMERIC_MAX_SCALE {
        ereturn!(
            escontext,
            -1,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "NUMERIC scale %d must be between %d and %d",
                scale,
                NUMERIC_MIN_SCALE,
                NUMERIC_MAX_SCALE
            )
        );
    }

    make_numeric_typmod(precision, scale)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numerictypmodin(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(numerictypmodin);
    let ta: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let tl: *mut int32;
    let mut n: c_int = 0; /* set by ArrayGetIntegerTypmods */
    let typmod: int32;

    tl = ArrayGetIntegerTypmods(ta, &raw mut n);

    if n == 2 {
        typmod = make_numeric_typmod_safe(*tl.add(0), *tl.add(1), null_mut());
    } else if n == 1 {
        /* scale defaults to zero */
        typmod = make_numeric_typmod_safe(*tl.add(0), 0, null_mut());
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid NUMERIC type modifier")
        );
        /* typmod = 0;				keep compiler quiet */
    }

    Int32GetDatum(typmod)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numerictypmodout(fcinfo: FunctionCallInfo) -> Datum {
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 0);
    let res: *mut c_char = palloc(64) as *mut c_char;

    if is_valid_numeric_typmod(typmod) {
        snprintf!(
            res,
            64,
            "(%d,%d)",
            numeric_typmod_precision(typmod),
            numeric_typmod_scale(typmod)
        );
    } else {
        *res = b'\0' as c_char;
    }

    CStringGetDatum(res)
}

/* ----------------------------------------------------------------------
 *
 * Sign manipulation, rounding and the like
 *
 * ----------------------------------------------------------------------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_abs(fcinfo: FunctionCallInfo) -> Datum {
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let res: Numeric;

    /*
     * Do it the easy way directly on the packed format
     */
    res = duplicate_numeric(num);

    /* the int expressions are converted to the uint16 fields */
    if NUMERIC_IS_SHORT(num) {
        (*res).choice.n_short.n_header =
            ((*num).choice.n_short.n_header as c_int & !NUMERIC_SHORT_SIGN_MASK) as uint16;
    } else if NUMERIC_IS_SPECIAL(num) {
        /* This changes -Inf to Inf, and doesn't affect NaN */
        (*res).choice.n_short.n_header =
            ((*num).choice.n_short.n_header as c_int & !NUMERIC_INF_SIGN_MASK) as uint16;
    } else {
        (*res).choice.n_long.n_sign_dscale = (NUMERIC_POS | NUMERIC_DSCALE(num)) as uint16;
    }

    NumericGetDatum(res as pg_sys::Numeric)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_uminus(fcinfo: FunctionCallInfo) -> Datum {
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let res: Numeric;

    /*
     * Do it the easy way directly on the packed format
     */
    res = duplicate_numeric(num);

    /* the int expressions are converted to the uint16 fields */
    if NUMERIC_IS_SPECIAL(num) {
        /* Flip the sign, if it's Inf or -Inf */
        if !NUMERIC_IS_NAN(num) {
            (*res).choice.n_short.n_header =
                ((*num).choice.n_short.n_header as c_int ^ NUMERIC_INF_SIGN_MASK) as uint16;
        }
    }
    /*
     * The packed format is known to be totally zero digit trimmed always. So
     * once we've eliminated specials, we can identify a zero by the fact that
     * there are no digits at all. Do nothing to a zero.
     */
    else if NUMERIC_NDIGITS(num) != 0 {
        /* Else, flip the sign */
        if NUMERIC_IS_SHORT(num) {
            (*res).choice.n_short.n_header =
                ((*num).choice.n_short.n_header as c_int ^ NUMERIC_SHORT_SIGN_MASK) as uint16;
        } else if NUMERIC_SIGN(num) == NUMERIC_POS {
            (*res).choice.n_long.n_sign_dscale = (NUMERIC_NEG | NUMERIC_DSCALE(num)) as uint16;
        } else {
            (*res).choice.n_long.n_sign_dscale = (NUMERIC_POS | NUMERIC_DSCALE(num)) as uint16;
        }
    }

    NumericGetDatum(res as pg_sys::Numeric)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_uplus(fcinfo: FunctionCallInfo) -> Datum {
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);

    NumericGetDatum(duplicate_numeric(num) as pg_sys::Numeric)
}

/*
 * numeric_sign_internal() -
 *
 * Returns -1 if the argument is less than 0, 0 if the argument is equal
 * to 0, and 1 if the argument is greater than zero.  Caller must have
 * taken care of the NaN case, but we can handle infinities here.
 */
unsafe fn numeric_sign_internal(num: Numeric) -> c_int {
    if NUMERIC_IS_SPECIAL(num) {
        Assert!(!NUMERIC_IS_NAN(num));
        /* Must be Inf or -Inf */
        if NUMERIC_IS_PINF(num) {
            return 1;
        } else {
            return -1;
        }
    }
    /*
     * The packed format is known to be totally zero digit trimmed always. So
     * once we've eliminated specials, we can identify a zero by the fact that
     * there are no digits at all.
     */
    else if NUMERIC_NDIGITS(num) == 0 {
        return 0;
    } else if NUMERIC_SIGN(num) == NUMERIC_NEG {
        return -1;
    } else {
        return 1;
    }
}

/*
 * numeric_sign() -
 *
 * returns -1 if the argument is less than 0, 0 if the argument is equal
 * to 0, and 1 if the argument is greater than zero.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_sign(fcinfo: FunctionCallInfo) -> Datum {
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);

    /*
     * Handle NaN (infinities can be handled normally)
     */
    if NUMERIC_IS_NAN(num) {
        return NumericGetDatum(make_result(&raw const const_nan) as pg_sys::Numeric);
    }

    match numeric_sign_internal(num) {
        0 => {
            return NumericGetDatum(make_result(&raw const const_zero) as pg_sys::Numeric);
        }
        1 => {
            return NumericGetDatum(make_result(&raw const const_one) as pg_sys::Numeric);
        }
        -1 => {
            return NumericGetDatum(make_result(&raw const const_minus_one) as pg_sys::Numeric);
        }
        _ => {}
    }

    Assert!(false);
    0 as Datum
}

/*
 * numeric_round() -
 *
 *	Round a value to have 'scale' digits after the decimal point.
 *	We allow negative 'scale', implying rounding before the decimal
 *	point --- Oracle interprets rounding that way.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_round(fcinfo: FunctionCallInfo) -> Datum {
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let mut scale: int32 = PG_GETARG_INT32(fcinfo, 1);
    let res: Numeric;
    let mut arg: NumericVar = zeroed(); /* uninitialized in the C */

    /*
     * Handle NaN and infinities
     */
    if NUMERIC_IS_SPECIAL(num) {
        return NumericGetDatum(duplicate_numeric(num) as pg_sys::Numeric);
    }

    /*
     * Limit the scale value to avoid possible overflow in calculations.
     *
     * These limits are based on the maximum number of digits a Numeric value
     * can have before and after the decimal point, but we must allow for one
     * extra digit before the decimal point, in case the most significant
     * digit rounds up; we must check if that causes Numeric overflow.
     */
    scale = Max(scale, -(NUMERIC_WEIGHT_MAX + 1) * DEC_DIGITS - 1);
    scale = Min(scale, NUMERIC_DSCALE_MAX);

    /*
     * Unpack the argument and round it at the proper digit position
     */
    init_var(&raw mut arg);
    set_var_from_num(num, &raw mut arg);

    round_var(&raw mut arg, scale);

    /* We don't allow negative output dscale */
    if scale < 0 {
        arg.dscale = 0;
    }

    /*
     * Return the rounded result
     */
    res = make_result(&raw const arg);

    free_var(&raw mut arg);
    NumericGetDatum(res as pg_sys::Numeric)
}

/*
 * numeric_trunc() -
 *
 *	Truncate a value to have 'scale' digits after the decimal point.
 *	We allow negative 'scale', implying a truncation before the decimal
 *	point --- Oracle interprets truncation that way.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_trunc(fcinfo: FunctionCallInfo) -> Datum {
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let mut scale: int32 = PG_GETARG_INT32(fcinfo, 1);
    let res: Numeric;
    let mut arg: NumericVar = zeroed(); /* uninitialized in the C */

    /*
     * Handle NaN and infinities
     */
    if NUMERIC_IS_SPECIAL(num) {
        return NumericGetDatum(duplicate_numeric(num) as pg_sys::Numeric);
    }

    /*
     * Limit the scale value to avoid possible overflow in calculations.
     *
     * These limits are based on the maximum number of digits a Numeric value
     * can have before and after the decimal point.
     */
    scale = Max(scale, -(NUMERIC_WEIGHT_MAX + 1) * DEC_DIGITS);
    scale = Min(scale, NUMERIC_DSCALE_MAX);

    /*
     * Unpack the argument and truncate it at the proper digit position
     */
    init_var(&raw mut arg);
    set_var_from_num(num, &raw mut arg);

    trunc_var(&raw mut arg, scale);

    /* We don't allow negative output dscale */
    if scale < 0 {
        arg.dscale = 0;
    }

    /*
     * Return the truncated result
     */
    res = make_result(&raw const arg);

    free_var(&raw mut arg);
    NumericGetDatum(res as pg_sys::Numeric)
}

/*
 * numeric_ceil() -
 *
 *	Return the smallest integer greater than or equal to the argument
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_ceil(fcinfo: FunctionCallInfo) -> Datum {
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let res: Numeric;
    let mut result: NumericVar = zeroed(); /* uninitialized in the C */

    /*
     * Handle NaN and infinities
     */
    if NUMERIC_IS_SPECIAL(num) {
        return NumericGetDatum(duplicate_numeric(num) as pg_sys::Numeric);
    }

    init_var_from_num(num, &raw mut result);
    ceil_var(&raw const result, &raw mut result);

    res = make_result(&raw const result);
    free_var(&raw mut result);

    NumericGetDatum(res as pg_sys::Numeric)
}

/*
 * numeric_floor() -
 *
 *	Return the largest integer equal to or less than the argument
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_floor(fcinfo: FunctionCallInfo) -> Datum {
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let res: Numeric;
    let mut result: NumericVar = zeroed(); /* uninitialized in the C */

    /*
     * Handle NaN and infinities
     */
    if NUMERIC_IS_SPECIAL(num) {
        return NumericGetDatum(duplicate_numeric(num) as pg_sys::Numeric);
    }

    init_var_from_num(num, &raw mut result);
    floor_var(&raw const result, &raw mut result);

    res = make_result(&raw const result);
    free_var(&raw mut result);

    NumericGetDatum(res as pg_sys::Numeric)
}

/*
 * generate_series_numeric() -
 *
 *	Generate series of numeric.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn generate_series_numeric(fcinfo: FunctionCallInfo) -> Datum {
    generate_series_step_numeric(fcinfo)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn generate_series_step_numeric(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(generate_series_step_numeric);
    let mut fctx: *mut generate_series_numeric_fctx;
    let mut funcctx: *mut FuncCallContext;
    let mut oldcontext: MemoryContext;

    if SRF_IS_FIRSTCALL(fcinfo) {
        let start_num: Numeric = PG_GETARG_NUMERIC(fcinfo, 0) as Numeric;
        let stop_num: Numeric = PG_GETARG_NUMERIC(fcinfo, 1) as Numeric;
        let mut steploc: NumericVar = const_one;

        /* Reject NaN and infinities in start and stop values */
        if NUMERIC_IS_SPECIAL(start_num) {
            if NUMERIC_IS_NAN(start_num) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("start value cannot be NaN")
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("start value cannot be infinity")
                );
            }
        }
        if NUMERIC_IS_SPECIAL(stop_num) {
            if NUMERIC_IS_NAN(stop_num) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("stop value cannot be NaN")
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("stop value cannot be infinity")
                );
            }
        }

        /* see if we were given an explicit step size */
        if PG_NARGS(fcinfo) == 3 {
            let step_num: Numeric = PG_GETARG_NUMERIC(fcinfo, 2) as Numeric;

            if NUMERIC_IS_SPECIAL(step_num) {
                if NUMERIC_IS_NAN(step_num) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                        errmsg!("step size cannot be NaN")
                    );
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                        errmsg!("step size cannot be infinity")
                    );
                }
            }

            init_var_from_num(step_num, &raw mut steploc);

            if cmp_var(&raw const steploc, &raw const const_zero) == 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("step size cannot equal zero")
                );
            }
        }

        /* create a function context for cross-call persistence */
        funcctx = SRF_FIRSTCALL_INIT(fcinfo);

        /*
         * Switch to memory context appropriate for multiple function calls.
         */
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        /* allocate memory for user context */
        fctx = palloc_object::<generate_series_numeric_fctx>();

        /*
         * Use fctx to keep state from call to call. Seed current with the
         * original start value. We must copy the start_num and stop_num
         * values rather than pointing to them, since we may have detoasted
         * them in the per-call context.
         */
        init_var(&raw mut (*fctx).current);
        init_var(&raw mut (*fctx).stop);
        init_var(&raw mut (*fctx).step);

        set_var_from_num(start_num, &raw mut (*fctx).current);
        set_var_from_num(stop_num, &raw mut (*fctx).stop);
        set_var_from_var(&raw const steploc, &raw mut (*fctx).step);

        (*funcctx).user_fctx = fctx as *mut c_void;
        MemoryContextSwitchTo(oldcontext);
    }

    /* stuff done on every call of the function */
    funcctx = SRF_PERCALL_SETUP(fcinfo);

    /*
     * Get the saved state and use current state as the result of this
     * iteration.
     */
    fctx = (*funcctx).user_fctx as *mut generate_series_numeric_fctx;

    if ((*fctx).step.sign == NUMERIC_POS
        && cmp_var(&raw const (*fctx).current, &raw const (*fctx).stop) <= 0)
        || ((*fctx).step.sign == NUMERIC_NEG
            && cmp_var(&raw const (*fctx).current, &raw const (*fctx).stop) >= 0)
    {
        let result: Numeric = make_result(&raw const (*fctx).current);

        /* switch to memory context appropriate for iteration calculation */
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        /* increment current in preparation for next iteration */
        add_var(
            &raw const (*fctx).current,
            &raw const (*fctx).step,
            &raw mut (*fctx).current,
        );
        MemoryContextSwitchTo(oldcontext);

        /* do when there is more left to send */
        SRF_RETURN_NEXT!(fcinfo, funcctx, NumericGetDatum(result as pg_sys::Numeric));
    } else {
        /* do when there is no more left */
        SRF_RETURN_DONE!(fcinfo, funcctx);
    }
}

/*
 * Planner support function for generate_series(numeric, numeric [, numeric])
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn generate_series_numeric_support(fcinfo: FunctionCallInfo) -> Datum {
    let rawreq: *mut Node = PG_GETARG_POINTER(fcinfo, 0) as *mut Node;
    let mut ret: *mut Node = null_mut();

    if IsA(rawreq, T_SupportRequestRows) {
        /* Try to estimate the number of rows returned */
        let req: *mut SupportRequestRows = rawreq as *mut SupportRequestRows;

        if is_funcclause((*req).node) {
            /* be paranoid */
            let args: *mut List = (*((*req).node as *mut FuncExpr)).args;
            let arg1: *mut Node;
            let arg2: *mut Node;
            let arg3: *mut Node;

            /* We can use estimated argument values here */
            arg1 = estimate_expression_value((*req).root, *linitial(args) as *mut Node);
            arg2 = estimate_expression_value((*req).root, *lsecond(args) as *mut Node);
            if list_length(args) >= 3 {
                arg3 = estimate_expression_value((*req).root, *lthird(args) as *mut Node);
            } else {
                arg3 = null_mut();
            }

            /*
             * If any argument is constant NULL, we can safely assume that
             * zero rows are returned.  Otherwise, if they're all non-NULL
             * constants, we can calculate the number of rows that will be
             * returned.
             */
            if (IsA(arg1, T_Const) && (*(arg1 as *mut Const)).constisnull)
                || (IsA(arg2, T_Const) && (*(arg2 as *mut Const)).constisnull)
                || (!arg3.is_null() && IsA(arg3, T_Const) && (*(arg3 as *mut Const)).constisnull)
            {
                (*req).rows = 0 as c_double;
                ret = req as *mut Node;
            } else if IsA(arg1, T_Const)
                && IsA(arg2, T_Const)
                && (arg3.is_null() || IsA(arg3, T_Const))
            {
                let start_num: Numeric;
                let stop_num: Numeric;
                let mut step: NumericVar = const_one;

                /*
                 * If any argument is NaN or infinity, generate_series() will
                 * error out, so we needn't produce an estimate.
                 */
                start_num = DatumGetNumeric((*(arg1 as *mut Const)).constvalue) as Numeric;
                stop_num = DatumGetNumeric((*(arg2 as *mut Const)).constvalue) as Numeric;

                if NUMERIC_IS_SPECIAL(start_num) || NUMERIC_IS_SPECIAL(stop_num) {
                    return PointerGetDatum(null_mut::<c_void>());
                }

                if !arg3.is_null() {
                    let step_num: Numeric;

                    step_num = DatumGetNumeric((*(arg3 as *mut Const)).constvalue) as Numeric;

                    if NUMERIC_IS_SPECIAL(step_num) {
                        return PointerGetDatum(null_mut::<c_void>());
                    }

                    init_var_from_num(step_num, &raw mut step);
                }

                /*
                 * The number of rows that will be returned is given by
                 * floor((stop - start) / step) + 1, if the sign of step
                 * matches the sign of stop - start.  Otherwise, no rows will
                 * be returned.
                 */
                if cmp_var(&raw const step, &raw const const_zero) != 0 {
                    let mut start: NumericVar = zeroed(); /* uninitialized in the C */
                    let mut stop: NumericVar = zeroed(); /* uninitialized in the C */
                    let mut res: NumericVar = zeroed(); /* uninitialized in the C */

                    init_var_from_num(start_num, &raw mut start);
                    init_var_from_num(stop_num, &raw mut stop);

                    init_var(&raw mut res);
                    sub_var(&raw const stop, &raw const start, &raw mut res);

                    if step.sign != res.sign {
                        /* no rows will be returned */
                        (*req).rows = 0 as c_double;
                        ret = req as *mut Node;
                    } else {
                        if !arg3.is_null() {
                            div_var(
                                &raw const res,
                                &raw const step,
                                &raw mut res,
                                0,
                                false,
                                false,
                            );
                        } else {
                            trunc_var(&raw mut res, 0); /* step = 1 */
                        }

                        /* double + int, in double */
                        (*req).rows =
                            numericvar_to_double_no_overflow(&raw const res) + 1 as c_double;
                        ret = req as *mut Node;
                    }

                    free_var(&raw mut res);
                }
            }
        }
    }

    PointerGetDatum(ret)
}

/*
 * Implements the numeric version of the width_bucket() function
 * defined by SQL2003. See also width_bucket_float8().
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
pub unsafe extern "C" fn width_bucket_numeric(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(width_bucket_numeric);
    let operand: Numeric = PG_GETARG_NUMERIC(fcinfo, 0) as Numeric;
    let bound1: Numeric = PG_GETARG_NUMERIC(fcinfo, 1) as Numeric;
    let bound2: Numeric = PG_GETARG_NUMERIC(fcinfo, 2) as Numeric;
    let count: int32 = PG_GETARG_INT32(fcinfo, 3);
    let mut count_var: NumericVar = zeroed(); /* uninitialized in the C */
    let mut result_var: NumericVar = zeroed(); /* uninitialized in the C */
    let mut result: int32 = 0; /* set by numericvar_to_int32 */

    if count <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_ARGUMENT_FOR_WIDTH_BUCKET_FUNCTION),
            errmsg!("count must be greater than zero")
        );
    }

    if NUMERIC_IS_SPECIAL(bound1) || NUMERIC_IS_SPECIAL(bound2) {
        if NUMERIC_IS_NAN(bound1) || NUMERIC_IS_NAN(bound2) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_ARGUMENT_FOR_WIDTH_BUCKET_FUNCTION),
                errmsg!("lower and upper bounds cannot be NaN")
            );
        }

        if NUMERIC_IS_INF(bound1) || NUMERIC_IS_INF(bound2) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_ARGUMENT_FOR_WIDTH_BUCKET_FUNCTION),
                errmsg!("lower and upper bounds must be finite")
            );
        }
    }

    init_var(&raw mut result_var);
    init_var(&raw mut count_var);

    /* Convert 'count' to a numeric, for ease of use later */
    int64_to_numericvar(count as int64, &raw mut count_var);

    match cmp_numerics(bound1, bound2) {
        0 => {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_ARGUMENT_FOR_WIDTH_BUCKET_FUNCTION),
                errmsg!("lower bound cannot equal upper bound")
            );
        }

        /* bound1 < bound2 */
        -1 => {
            if cmp_numerics(operand, bound1) < 0 {
                set_var_from_var(&raw const const_zero, &raw mut result_var);
            } else if cmp_numerics(operand, bound2) >= 0 {
                add_var(
                    &raw const count_var,
                    &raw const const_one,
                    &raw mut result_var,
                );
            } else {
                compute_bucket(
                    operand,
                    bound1,
                    bound2,
                    &raw const count_var,
                    &raw mut result_var,
                );
            }
        }

        /* bound1 > bound2 */
        1 => {
            if cmp_numerics(operand, bound1) > 0 {
                set_var_from_var(&raw const const_zero, &raw mut result_var);
            } else if cmp_numerics(operand, bound2) <= 0 {
                add_var(
                    &raw const count_var,
                    &raw const const_one,
                    &raw mut result_var,
                );
            } else {
                compute_bucket(
                    operand,
                    bound1,
                    bound2,
                    &raw const count_var,
                    &raw mut result_var,
                );
            }
        }

        /* the C's switch has no other case */
        _ => {}
    }

    /* if result exceeds the range of a legal int4, we ereport here */
    if !numericvar_to_int32(&raw const result_var, &raw mut result) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("integer out of range")
        );
    }

    free_var(&raw mut count_var);
    free_var(&raw mut result_var);

    Int32GetDatum(result)
}

/*
 * 'operand' is inside the bucket range, so determine the correct
 * bucket for it to go in. The calculations performed by this function
 * are derived directly from the SQL2003 spec. Note however that we
 * multiply by count before dividing, to avoid unnecessary roundoff error.
 */
unsafe fn compute_bucket(
    operand: Numeric,
    bound1: Numeric,
    bound2: Numeric,
    count_var: *const NumericVar,
    result_var: *mut NumericVar,
) {
    let mut bound1_var: NumericVar = zeroed(); /* uninitialized in the C */
    let mut bound2_var: NumericVar = zeroed(); /* uninitialized in the C */
    let mut operand_var: NumericVar = zeroed(); /* uninitialized in the C */

    init_var_from_num(bound1, &raw mut bound1_var);
    init_var_from_num(bound2, &raw mut bound2_var);
    init_var_from_num(operand, &raw mut operand_var);

    /*
     * Per spec, bound1 is inclusive and bound2 is exclusive, and so we have
     * bound1 <= operand < bound2 or bound1 >= operand > bound2.  Either way,
     * the result is ((operand - bound1) * count) / (bound2 - bound1) + 1,
     * where the quotient is computed using floor division (i.e., division to
     * zero decimal places with truncation), which guarantees that the result
     * is in the range [1, count].  Reversing the bounds doesn't affect the
     * computation, because the signs cancel out when dividing.
     */
    sub_var(
        &raw const operand_var,
        &raw const bound1_var,
        &raw mut operand_var,
    );
    sub_var(
        &raw const bound2_var,
        &raw const bound1_var,
        &raw mut bound2_var,
    );

    mul_var(
        &raw const operand_var,
        count_var,
        &raw mut operand_var,
        operand_var.dscale.wrapping_add((*count_var).dscale),
    );
    div_var(
        &raw const operand_var,
        &raw const bound2_var,
        result_var,
        0,
        false,
        true,
    );
    add_var(result_var, &raw const const_one, result_var);

    free_var(&raw mut bound1_var);
    free_var(&raw mut bound2_var);
    free_var(&raw mut operand_var);
}

/* ----------------------------------------------------------------------
 *
 * Comparison functions
 *
 * Note: btree indexes need these routines not to leak memory; therefore,
 * be careful to free working copies of toasted datums.  Most places don't
 * need to be so careful.
 *
 * Sort support:
 *
 * We implement the sortsupport strategy routine in order to get the benefit of
 * abbreviation. The ordinary numeric comparison can be quite slow as a result
 * of palloc/pfree cycles (due to detoasting packed values for alignment);
 * while this could be worked on itself, the abbreviation strategy gives more
 * speedup in many common cases.
 *
 * The abbreviated format is an int64. The representation is negated relative
 * to the original value, because we use the largest negative value for NaN,
 * which sorts higher than other values. We convert the absolute value of the
 * numeric to a 63-bit positive value, and then negate it if the original
 * number was positive.
 *
 * We abort the abbreviation process if the abbreviation cardinality is below
 * 0.01% of the row count (1 per 10k non-null rows).  The actual break-even
 * point is somewhat below that, perhaps 1 per 30k (at 1 per 100k there's a
 * very small penalty), but we don't want to build up too many abbreviated
 * values before first testing for abort, so we take the slightly pessimistic
 * number.  We make no attempt to estimate the cardinality of the real values,
 * since it plays no part in the cost model here (if the abbreviation is equal,
 * the cost of comparing equal and unequal underlying values is comparable).
 * We discontinue even checking for abort (saving us the hashing overhead) if
 * the estimated cardinality gets to 100k; that would be enough to support many
 * billions of rows while doing no worse than breaking even.
 *
 * ----------------------------------------------------------------------
 */

/*
 * Sort support strategy routine.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_sortsupport(fcinfo: FunctionCallInfo) -> Datum {
    let ssup: SortSupport = PG_GETARG_POINTER(fcinfo, 0) as SortSupport;

    (*ssup).comparator = Some(numeric_fast_cmp);

    if (*ssup).abbreviate {
        let nss: *mut NumericSortSupport;
        let oldcontext: MemoryContext = MemoryContextSwitchTo((*ssup).ssup_cxt);

        nss = palloc_object::<NumericSortSupport>();

        /*
         * palloc a buffer for handling unaligned packed values in addition to
         * the support struct
         */
        /* int arithmetic, converted to Size */
        (*nss).buf = palloc((VARATT_SHORT_MAX + VARHDRSZ + 1) as Size);

        (*nss).input_count = 0;
        (*nss).estimating = true;
        initHyperLogLog(&raw mut (*nss).abbr_card, 10);

        (*ssup).ssup_extra = nss as *mut c_void;

        (*ssup).abbrev_full_comparator = (*ssup).comparator;
        (*ssup).comparator = Some(numeric_cmp_abbrev);
        (*ssup).abbrev_converter = Some(numeric_abbrev_convert);
        (*ssup).abbrev_abort = Some(numeric_abbrev_abort);

        MemoryContextSwitchTo(oldcontext);
    }

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * Abbreviate a numeric datum, handling NaNs and detoasting
 * (must not leak memory!)
 *
 * Static in the C, but stored in a C function pointer, so it has the C ABI.
 * Likewise numeric_abbrev_abort, numeric_fast_cmp and numeric_cmp_abbrev.
 */
unsafe extern "C" fn numeric_abbrev_convert(original_datum: Datum, ssup: SortSupport) -> Datum {
    let nss: *mut NumericSortSupport = (*ssup).ssup_extra as *mut NumericSortSupport;
    let original_varatt: *mut c_void = PG_DETOAST_DATUM_PACKED(original_datum) as *mut c_void;
    let value: Numeric;
    let result: Datum;

    (*nss).input_count += 1;

    /*
     * This is to handle packed datums without needing a palloc/pfree cycle;
     * we keep and reuse a buffer large enough to handle any short datum.
     */
    if VARATT_IS_SHORT(original_varatt) {
        let buf: *mut c_void = (*nss).buf;
        let sz: Size = VARSIZE_SHORT(original_varatt) - VARHDRSZ_SHORT;

        Assert!(sz <= VARATT_SHORT_MAX as Size - VARHDRSZ_SHORT);

        SET_VARSIZE(buf, VARHDRSZ as Size + sz);
        memcpy(
            VARDATA(buf) as *mut c_void,
            VARDATA_SHORT(original_varatt) as *const c_void,
            sz,
        );

        value = buf as Numeric;
    } else {
        value = original_varatt as Numeric;
    }

    if NUMERIC_IS_SPECIAL(value) {
        if NUMERIC_IS_PINF(value) {
            result = NUMERIC_ABBREV_PINF();
        } else if NUMERIC_IS_NINF(value) {
            result = NUMERIC_ABBREV_NINF();
        } else {
            result = NUMERIC_ABBREV_NAN();
        }
    } else {
        let mut var: NumericVar = zeroed(); /* uninitialized in the C */

        init_var_from_num(value, &raw mut var);

        result = numeric_abbrev_convert_var(&raw const var, nss);
    }

    /* should happen only for external/compressed toasts */
    if original_varatt != DatumGetPointer(original_datum) {
        pfree(original_varatt);
    }

    result
}

/*
 * Consider whether to abort abbreviation.
 *
 * We pay no attention to the cardinality of the non-abbreviated data. There is
 * no reason to do so: unlike text, we have no fast check for equal values, so
 * we pay the full overhead whenever the abbreviations are equal regardless of
 * whether the underlying values are also equal.
 */
unsafe extern "C" fn numeric_abbrev_abort(memtupcount: c_int, ssup: SortSupport) -> bool {
    pg_func!(numeric_abbrev_abort);
    let nss: *mut NumericSortSupport = (*ssup).ssup_extra as *mut NumericSortSupport;
    let abbr_card: c_double;

    if memtupcount < 10000 || (*nss).input_count < 10000 || !(*nss).estimating {
        return false;
    }

    abbr_card = estimateHyperLogLog(&raw mut (*nss).abbr_card);

    /*
     * If we have >100k distinct values, then even if we were sorting many
     * billion rows we'd likely still break even, and the penalty of undoing
     * that many rows of abbrevs would probably not be worth it. Stop even
     * counting at that point.
     */
    if abbr_card > 100000.0 {
        if trace_sort {
            elog!(
                LOG,
                "numeric_abbrev: estimation ends at cardinality %f after %lld values (%d rows)",
                abbr_card,
                (*nss).input_count,
                memtupcount
            );
        }
        (*nss).estimating = false;
        return false;
    }

    /*
     * Target minimum cardinality is 1 per ~10k of non-null inputs.  (The
     * break even point is somewhere between one per 100k rows, where
     * abbreviation has a very slight penalty, and 1 per 10k where it wins by
     * a measurable percentage.)  We use the relatively pessimistic 10k
     * threshold, and add a 0.5 row fudge factor, because it allows us to
     * abort earlier on genuinely pathological data where we've had exactly
     * one abbreviated value in the first 10k (non-null) rows.
     */
    if abbr_card < (*nss).input_count as c_double / 10000.0 + 0.5 {
        if trace_sort {
            elog!(
                LOG,
                "numeric_abbrev: aborting abbreviation at cardinality %f below threshold %f after %lld values (%d rows)",
                abbr_card,
                (*nss).input_count as c_double / 10000.0 + 0.5,
                (*nss).input_count,
                memtupcount
            );
        }
        return true;
    }

    if trace_sort {
        elog!(
            LOG,
            "numeric_abbrev: cardinality %f after %lld values (%d rows)",
            abbr_card,
            (*nss).input_count,
            memtupcount
        );
    }

    false
}

/*
 * Non-fmgr interface to the comparison routine to allow sortsupport to elide
 * the fmgr call.  The saving here is small given how slow numeric comparisons
 * are, but it is a required part of the sort support API when abbreviations
 * are performed.
 *
 * Two palloc/pfree cycles could be saved here by using persistent buffers for
 * aligning short-varlena inputs, but this has not so far been considered to
 * be worth the effort.
 */
#[allow(unused_variables)]
unsafe extern "C" fn numeric_fast_cmp(x: Datum, y: Datum, ssup: SortSupport) -> c_int {
    let nx: Numeric = DatumGetNumeric(x) as Numeric;
    let ny: Numeric = DatumGetNumeric(y) as Numeric;
    let result: c_int;

    result = cmp_numerics(nx, ny);

    if nx as Pointer != DatumGetPointer(x) {
        pfree(nx as *mut c_void);
    }
    if ny as Pointer != DatumGetPointer(y) {
        pfree(ny as *mut c_void);
    }

    result
}

/*
 * Compare abbreviations of values. (Abbreviations may be equal where the true
 * values differ, but if the abbreviations differ, they must reflect the
 * ordering of the true values.)
 */
#[allow(unused_variables)]
unsafe extern "C" fn numeric_cmp_abbrev(x: Datum, y: Datum, ssup: SortSupport) -> c_int {
    /*
     * NOTE WELL: this is intentionally backwards, because the abbreviation is
     * negated relative to the original value, to handle NaN/infinity cases.
     */
    if DatumGetNumericAbbrev(x) < DatumGetNumericAbbrev(y) {
        return 1;
    }
    if DatumGetNumericAbbrev(x) > DatumGetNumericAbbrev(y) {
        return -1;
    }
    0
}

/*
 * Abbreviate a NumericVar into the 64-bit sortsupport size.
 *
 * The 31-bit value is constructed as:
 *
 *	0 + 7bits digit weight + 24 bits digit value
 *
 * where the digit weight is in single decimal digits, not digit words, and
 * stored in excess-44 representation[1]. The 24-bit digit value is the 7 most
 * significant decimal digits of the value converted to binary. Values whose
 * weights would fall outside the representable range are rounded off to zero
 * (which is also used to represent actual zeros) or to 0x7FFFFFFF (which
 * otherwise cannot occur). Abbreviation therefore fails to gain any advantage
 * where values are outside the range 10^-44 to 10^83, which is not considered
 * to be a serious limitation, or when values are of the same magnitude and
 * equal in the first 7 decimal digits, which is considered to be an
 * unavoidable limitation given the available bits. (Stealing three more bits
 * to compare another digit would narrow the range of representable weights by
 * a factor of 8, which starts to look like a real limiting factor.)
 *
 * (The value 44 for the excess is essentially arbitrary)
 *
 * The 63-bit value is constructed as:
 *
 *	0 + 7bits weight + 4 x 14-bit packed digit words
 *
 * The weight in this case is again stored in excess-44, but this time it is
 * the original weight in digit words (i.e. powers of 10000). The first four
 * digit words of the value (if present; trailing zeros are assumed as needed)
 * are packed into 14 bits each to form the rest of the value. Again,
 * out-of-range values are rounded off to 0 or 0x7FFFFFFFFFFFFFFF. The
 * representable range in this case is 10^-176 to 10^332, which is considered
 * to be good enough for all practical purposes, and comparison of 4 words
 * means that at least 13 decimal digits are compared, which is considered to
 * be a reasonable compromise between effectiveness and efficiency in computing
 * the abbreviation.
 *
 * (The value 44 for the excess is even more arbitrary here, it was chosen just
 * to match the value used in the 31-bit case)
 *
 * [1] - Excess-k representation means that the value is offset by adding 'k'
 * and then treated as unsigned, so the smallest representable value is stored
 * with all bits zero. This allows simple comparisons to work on the composite
 * value.
 */
unsafe fn numeric_abbrev_convert_var(
    var: *const NumericVar,
    nss: *mut NumericSortSupport,
) -> Datum {
    let ndigits: c_int = (*var).ndigits;
    let weight: c_int = (*var).weight;
    let mut result: int64;

    if ndigits == 0 || weight < -44 {
        result = 0;
    } else if weight > 83 {
        result = PG_INT64_MAX;
    } else {
        /* weight + 44 is in [0, 127] here */
        result = ((weight + 44) as int64) << 56;

        /*
         * Each case of the C's switch falls through (pg_fallthrough) to the
         * next; here each arm repeats the code of the cases below it.
         */
        match ndigits {
            1 => {
                result |= (*(*var).digits.add(0) as int64) << 42;
            }
            2 => {
                result |= (*(*var).digits.add(1) as int64) << 28;
                result |= (*(*var).digits.add(0) as int64) << 42;
            }
            3 => {
                result |= (*(*var).digits.add(2) as int64) << 14;
                result |= (*(*var).digits.add(1) as int64) << 28;
                result |= (*(*var).digits.add(0) as int64) << 42;
            }
            _ => {
                /* default: */
                result |= *(*var).digits.add(3) as int64;
                result |= (*(*var).digits.add(2) as int64) << 14;
                result |= (*(*var).digits.add(1) as int64) << 28;
                result |= (*(*var).digits.add(0) as int64) << 42;
            }
        }
    }

    /* the abbrev is negated relative to the original */
    if (*var).sign == NUMERIC_POS {
        result = -result;
    }

    if (*nss).estimating {
        let tmp: uint32 = (result as uint32) ^ ((result as uint64 >> 32) as uint32);

        addHyperLogLog(&raw mut (*nss).abbr_card, DatumGetUInt32(hash_uint32(tmp)));
    }

    NumericAbbrevGetDatum(result)
}

/*
 * Ordinary (non-sortsupport) comparisons follow.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_cmp(fcinfo: FunctionCallInfo) -> Datum {
    /* PERF: small operands, see small_numeric_cmp() */
    if let Some(c) = small_numeric_cmp(PG_GETARG_DATUM(fcinfo, 0), PG_GETARG_DATUM(fcinfo, 1)) {
        return Int32GetDatum(c);
    }
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num1: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let mut argbuf1 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num2: Numeric = numeric_arg_local(fcinfo, 1, &raw mut argbuf1);
    let result: c_int;

    result = cmp_numerics(num1, num2);

    numeric_arg_free(fcinfo, num1, 0, &raw mut argbuf0);
    numeric_arg_free(fcinfo, num2, 1, &raw mut argbuf1);

    Int32GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_eq(fcinfo: FunctionCallInfo) -> Datum {
    /* PERF: small operands, see small_numeric_cmp() */
    if let Some(c) = small_numeric_cmp(PG_GETARG_DATUM(fcinfo, 0), PG_GETARG_DATUM(fcinfo, 1)) {
        return BoolGetDatum(c == 0);
    }
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num1: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let mut argbuf1 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num2: Numeric = numeric_arg_local(fcinfo, 1, &raw mut argbuf1);
    let result: bool;

    result = cmp_numerics(num1, num2) == 0;

    numeric_arg_free(fcinfo, num1, 0, &raw mut argbuf0);
    numeric_arg_free(fcinfo, num2, 1, &raw mut argbuf1);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_ne(fcinfo: FunctionCallInfo) -> Datum {
    /* PERF: small operands, see small_numeric_cmp() */
    if let Some(c) = small_numeric_cmp(PG_GETARG_DATUM(fcinfo, 0), PG_GETARG_DATUM(fcinfo, 1)) {
        return BoolGetDatum(c != 0);
    }
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num1: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let mut argbuf1 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num2: Numeric = numeric_arg_local(fcinfo, 1, &raw mut argbuf1);
    let result: bool;

    result = cmp_numerics(num1, num2) != 0;

    numeric_arg_free(fcinfo, num1, 0, &raw mut argbuf0);
    numeric_arg_free(fcinfo, num2, 1, &raw mut argbuf1);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_gt(fcinfo: FunctionCallInfo) -> Datum {
    /* PERF: small operands, see small_numeric_cmp() */
    if let Some(c) = small_numeric_cmp(PG_GETARG_DATUM(fcinfo, 0), PG_GETARG_DATUM(fcinfo, 1)) {
        return BoolGetDatum(c > 0);
    }
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num1: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let mut argbuf1 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num2: Numeric = numeric_arg_local(fcinfo, 1, &raw mut argbuf1);
    let result: bool;

    result = cmp_numerics(num1, num2) > 0;

    numeric_arg_free(fcinfo, num1, 0, &raw mut argbuf0);
    numeric_arg_free(fcinfo, num2, 1, &raw mut argbuf1);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_ge(fcinfo: FunctionCallInfo) -> Datum {
    /* PERF: small operands, see small_numeric_cmp() */
    if let Some(c) = small_numeric_cmp(PG_GETARG_DATUM(fcinfo, 0), PG_GETARG_DATUM(fcinfo, 1)) {
        return BoolGetDatum(c >= 0);
    }
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num1: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let mut argbuf1 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num2: Numeric = numeric_arg_local(fcinfo, 1, &raw mut argbuf1);
    let result: bool;

    result = cmp_numerics(num1, num2) >= 0;

    numeric_arg_free(fcinfo, num1, 0, &raw mut argbuf0);
    numeric_arg_free(fcinfo, num2, 1, &raw mut argbuf1);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_lt(fcinfo: FunctionCallInfo) -> Datum {
    /* PERF: small operands, see small_numeric_cmp() */
    if let Some(c) = small_numeric_cmp(PG_GETARG_DATUM(fcinfo, 0), PG_GETARG_DATUM(fcinfo, 1)) {
        return BoolGetDatum(c < 0);
    }
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num1: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let mut argbuf1 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num2: Numeric = numeric_arg_local(fcinfo, 1, &raw mut argbuf1);
    let result: bool;

    result = cmp_numerics(num1, num2) < 0;

    numeric_arg_free(fcinfo, num1, 0, &raw mut argbuf0);
    numeric_arg_free(fcinfo, num2, 1, &raw mut argbuf1);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_le(fcinfo: FunctionCallInfo) -> Datum {
    /* PERF: small operands, see small_numeric_cmp() */
    if let Some(c) = small_numeric_cmp(PG_GETARG_DATUM(fcinfo, 0), PG_GETARG_DATUM(fcinfo, 1)) {
        return BoolGetDatum(c <= 0);
    }
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num1: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let mut argbuf1 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num2: Numeric = numeric_arg_local(fcinfo, 1, &raw mut argbuf1);
    let result: bool;

    result = cmp_numerics(num1, num2) <= 0;

    numeric_arg_free(fcinfo, num1, 0, &raw mut argbuf0);
    numeric_arg_free(fcinfo, num2, 1, &raw mut argbuf1);

    BoolGetDatum(result)
}

unsafe fn cmp_numerics(num1: Numeric, num2: Numeric) -> c_int {
    let result: c_int;

    /*
     * We consider all NANs to be equal and larger than any non-NAN (including
     * Infinity).  This is somewhat arbitrary; the important thing is to have
     * a consistent sort order.
     */
    if NUMERIC_IS_SPECIAL(num1) {
        if NUMERIC_IS_NAN(num1) {
            if NUMERIC_IS_NAN(num2) {
                result = 0; /* NAN = NAN */
            } else {
                result = 1; /* NAN > non-NAN */
            }
        } else if NUMERIC_IS_PINF(num1) {
            if NUMERIC_IS_NAN(num2) {
                result = -1; /* PINF < NAN */
            } else if NUMERIC_IS_PINF(num2) {
                result = 0; /* PINF = PINF */
            } else {
                result = 1; /* PINF > anything else */
            }
        } else {
            /* num1 must be NINF */
            if NUMERIC_IS_NINF(num2) {
                result = 0; /* NINF = NINF */
            } else {
                result = -1; /* NINF < anything else */
            }
        }
    } else if NUMERIC_IS_SPECIAL(num2) {
        if NUMERIC_IS_NINF(num2) {
            result = 1; /* normal > NINF */
        } else {
            result = -1; /* normal < NAN or PINF */
        }
    } else {
        /* the size_t digit counts are converted to the int parameters */
        result = cmp_var_common(
            NUMERIC_DIGITS(num1),
            NUMERIC_NDIGITS(num1) as c_int,
            NUMERIC_WEIGHT(num1),
            NUMERIC_SIGN(num1),
            NUMERIC_DIGITS(num2),
            NUMERIC_NDIGITS(num2) as c_int,
            NUMERIC_WEIGHT(num2),
            NUMERIC_SIGN(num2),
        );
    }

    result
}

/*
 * in_range support function for numeric.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn in_range_numeric_numeric(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(in_range_numeric_numeric);
    let val: Numeric = PG_GETARG_NUMERIC(fcinfo, 0) as Numeric;
    let base: Numeric = PG_GETARG_NUMERIC(fcinfo, 1) as Numeric;
    let offset: Numeric = PG_GETARG_NUMERIC(fcinfo, 2) as Numeric;
    let sub: bool = PG_GETARG_BOOL(fcinfo, 3);
    let less: bool = PG_GETARG_BOOL(fcinfo, 4);
    let result: bool;

    /*
     * Reject negative (including -Inf) or NaN offset.  Negative is per spec,
     * and NaN is because appropriate semantics for that seem non-obvious.
     */
    if NUMERIC_IS_NAN(offset) || NUMERIC_IS_NINF(offset) || NUMERIC_SIGN(offset) == NUMERIC_NEG {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PRECEDING_OR_FOLLOWING_SIZE),
            errmsg!("invalid preceding or following size in window function")
        );
    }

    /*
     * Deal with cases where val and/or base is NaN, following the rule that
     * NaN sorts after non-NaN (cf cmp_numerics).  The offset cannot affect
     * the conclusion.
     */
    if NUMERIC_IS_NAN(val) {
        if NUMERIC_IS_NAN(base) {
            result = true; /* NAN = NAN */
        } else {
            result = !less; /* NAN > non-NAN */
        }
    } else if NUMERIC_IS_NAN(base) {
        result = less; /* non-NAN < NAN */
    }
    /*
     * Deal with infinite offset (necessarily +Inf, at this point).
     */
    else if NUMERIC_IS_SPECIAL(offset) {
        Assert!(NUMERIC_IS_PINF(offset));
        if if sub {
            NUMERIC_IS_PINF(base)
        } else {
            NUMERIC_IS_NINF(base)
        } {
            /*
             * base +/- offset would produce NaN, so return true for any val
             * (see in_range_float8_float8() for reasoning).
             */
            result = true;
        } else if sub {
            /* base - offset must be -inf */
            if less {
                result = NUMERIC_IS_NINF(val); /* only -inf is <= sum */
            } else {
                result = true; /* any val is >= sum */
            }
        } else {
            /* base + offset must be +inf */
            if less {
                result = true; /* any val is <= sum */
            } else {
                result = NUMERIC_IS_PINF(val); /* only +inf is >= sum */
            }
        }
    }
    /*
     * Deal with cases where val and/or base is infinite.  The offset, being
     * now known finite, cannot affect the conclusion.
     */
    else if NUMERIC_IS_SPECIAL(val) {
        if NUMERIC_IS_PINF(val) {
            if NUMERIC_IS_PINF(base) {
                result = true; /* PINF = PINF */
            } else {
                result = !less; /* PINF > any other non-NAN */
            }
        } else {
            /* val must be NINF */
            if NUMERIC_IS_NINF(base) {
                result = true; /* NINF = NINF */
            } else {
                result = less; /* NINF < anything else */
            }
        }
    } else if NUMERIC_IS_SPECIAL(base) {
        if NUMERIC_IS_NINF(base) {
            result = !less; /* normal > NINF */
        } else {
            result = less; /* normal < PINF */
        }
    } else {
        /*
         * Otherwise go ahead and compute base +/- offset.  While it's
         * possible for this to overflow the numeric format, it's unlikely
         * enough that we don't take measures to prevent it.
         */
        let mut valv: NumericVar = zeroed(); /* uninitialized in the C */
        let mut basev: NumericVar = zeroed(); /* uninitialized in the C */
        let mut offsetv: NumericVar = zeroed(); /* uninitialized in the C */
        let mut sum: NumericVar = zeroed(); /* uninitialized in the C */

        init_var_from_num(val, &raw mut valv);
        init_var_from_num(base, &raw mut basev);
        init_var_from_num(offset, &raw mut offsetv);
        init_var(&raw mut sum);

        if sub {
            sub_var(&raw const basev, &raw const offsetv, &raw mut sum);
        } else {
            add_var(&raw const basev, &raw const offsetv, &raw mut sum);
        }

        if less {
            result = cmp_var(&raw const valv, &raw const sum) <= 0;
        } else {
            result = cmp_var(&raw const valv, &raw const sum) >= 0;
        }

        free_var(&raw mut sum);
    }

    PG_FREE_IF_COPY(fcinfo, val, 0);
    PG_FREE_IF_COPY(fcinfo, base, 1);
    PG_FREE_IF_COPY(fcinfo, offset, 2);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_numeric(fcinfo: FunctionCallInfo) -> Datum {
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let key: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let digit_hash: Datum;
    let result: Datum;
    let mut weight: c_int;
    let mut start_offset: c_int;
    let mut end_offset: c_int;
    let mut i: c_int;
    let hash_len: c_int;
    let digits: *mut NumericDigit;

    /* If it's NaN or infinity, don't try to hash the rest of the fields */
    if NUMERIC_IS_SPECIAL(key) {
        return UInt32GetDatum(0);
    }

    weight = NUMERIC_WEIGHT(key);
    start_offset = 0;
    end_offset = 0;

    /*
     * Omit any leading or trailing zeros from the input to the hash. The
     * numeric implementation *should* guarantee that leading and trailing
     * zeros are suppressed, but we're paranoid. Note that we measure the
     * starting and ending offsets in units of NumericDigits, not bytes.
     */
    digits = NUMERIC_DIGITS(key);
    i = 0;
    /* i is converted to size_t for the comparison */
    while (i as Size) < NUMERIC_NDIGITS(key) {
        if *digits.offset(i as isize) != 0 as NumericDigit {
            break;
        }

        start_offset += 1;

        /*
         * The weight is effectively the # of digits before the decimal point,
         * so decrement it for each leading zero we skip.
         */
        weight = weight.wrapping_sub(1);
        i += 1;
    }

    /*
     * If there are no non-zero digits, then the value of the number is zero,
     * regardless of any other fields.
     */
    if NUMERIC_NDIGITS(key) == start_offset as Size {
        return UInt32GetDatum(-1i32 as uint32);
    }

    /* the size_t is converted to int */
    i = NUMERIC_NDIGITS(key).wrapping_sub(1) as c_int;
    while i >= 0 {
        if *digits.offset(i as isize) != 0 as NumericDigit {
            break;
        }

        end_offset += 1;
        i -= 1;
    }

    /* If we get here, there should be at least one non-zero digit */
    Assert!(((start_offset + end_offset) as Size) < NUMERIC_NDIGITS(key));

    /*
     * Note that we don't hash on the Numeric's scale, since two numerics can
     * compare equal but have different scales. We also don't hash on the
     * sign, although we could: since a sign difference implies inequality,
     * this shouldn't affect correctness.
     */
    /* computed in size_t, converted to int */
    hash_len = NUMERIC_NDIGITS(key)
        .wrapping_sub(start_offset as Size)
        .wrapping_sub(end_offset as Size) as c_int;
    /* the size_t length is converted to the int parameter */
    digit_hash = hash_any(
        NUMERIC_DIGITS(key).offset(start_offset as isize) as *const c_uchar,
        (hash_len as Size).wrapping_mul(size_of::<NumericDigit>()) as c_int,
    );

    /* Mix in the weight, via XOR */
    /* the int weight is converted (sign-extended) to the Datum's width */
    result = digit_hash ^ weight as Datum;

    result
}

/*
 * Returns 64-bit value by hashing a value to a 64-bit value, with a seed.
 * Otherwise, similar to hash_numeric.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_numeric_extended(fcinfo: FunctionCallInfo) -> Datum {
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let key: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let seed: uint64 = PG_GETARG_INT64(fcinfo, 1) as uint64;
    let digit_hash: Datum;
    let result: Datum;
    let mut weight: c_int;
    let mut start_offset: c_int;
    let mut end_offset: c_int;
    let mut i: c_int;
    let hash_len: c_int;
    let digits: *mut NumericDigit;

    /* If it's NaN or infinity, don't try to hash the rest of the fields */
    if NUMERIC_IS_SPECIAL(key) {
        return UInt64GetDatum(seed);
    }

    weight = NUMERIC_WEIGHT(key);
    start_offset = 0;
    end_offset = 0;

    digits = NUMERIC_DIGITS(key);
    i = 0;
    /* i is converted to size_t for the comparison */
    while (i as Size) < NUMERIC_NDIGITS(key) {
        if *digits.offset(i as isize) != 0 as NumericDigit {
            break;
        }

        start_offset += 1;

        weight = weight.wrapping_sub(1);
        i += 1;
    }

    if NUMERIC_NDIGITS(key) == start_offset as Size {
        return UInt64GetDatum(seed.wrapping_sub(1));
    }

    /* the size_t is converted to int */
    i = NUMERIC_NDIGITS(key).wrapping_sub(1) as c_int;
    while i >= 0 {
        if *digits.offset(i as isize) != 0 as NumericDigit {
            break;
        }

        end_offset += 1;
        i -= 1;
    }

    Assert!(((start_offset + end_offset) as Size) < NUMERIC_NDIGITS(key));

    /* computed in size_t, converted to int */
    hash_len = NUMERIC_NDIGITS(key)
        .wrapping_sub(start_offset as Size)
        .wrapping_sub(end_offset as Size) as c_int;
    /* the size_t length is converted to the int parameter */
    digit_hash = hash_any_extended(
        NUMERIC_DIGITS(key).offset(start_offset as isize) as *const c_uchar,
        (hash_len as Size).wrapping_mul(size_of::<NumericDigit>()) as c_int,
        seed,
    );

    /* the int weight is converted (sign-extended) to uint64 */
    result = UInt64GetDatum(DatumGetUInt64(digit_hash) ^ weight as uint64);

    result
}

/* ----------------------------------------------------------------------
 *
 * Basic arithmetic functions
 *
 * ----------------------------------------------------------------------
 */

/*
 * numeric_add() -
 *
 *	Add two numerics
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_add(fcinfo: FunctionCallInfo) -> Datum {
    /* PERF: small operands, see small_numeric_read() */
    if let Some(res) = small_numeric_addsub(
        PG_GETARG_DATUM(fcinfo, 0),
        PG_GETARG_DATUM(fcinfo, 1),
        false,
    ) {
        return res;
    }
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num1: pg_sys::Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0) as pg_sys::Numeric;
    let mut argbuf1 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num2: pg_sys::Numeric = numeric_arg_local(fcinfo, 1, &raw mut argbuf1) as pg_sys::Numeric;
    let res: pg_sys::Numeric;

    res = numeric_add_safe(num1, num2, null_mut());

    NumericGetDatum(res)
}

/*
 * numeric_add_safe() -
 *
 *	Internal version of numeric_add() with support for soft error reporting.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_add_safe(
    num1: pg_sys::Numeric,
    num2: pg_sys::Numeric,
    escontext: *mut Node,
) -> pg_sys::Numeric {
    let num1: Numeric = num1 as Numeric;
    let num2: Numeric = num2 as Numeric;
    let mut arg1: NumericVar = zeroed(); /* uninitialized in the C */
    let mut arg2: NumericVar = zeroed(); /* uninitialized in the C */
    let mut result: NumericVar = zeroed(); /* uninitialized in the C */
    let res: Numeric;

    /*
     * Handle NaN and infinities
     */
    if NUMERIC_IS_SPECIAL(num1) || NUMERIC_IS_SPECIAL(num2) {
        if NUMERIC_IS_NAN(num1) || NUMERIC_IS_NAN(num2) {
            return make_result(&raw const const_nan) as pg_sys::Numeric;
        }
        if NUMERIC_IS_PINF(num1) {
            if NUMERIC_IS_NINF(num2) {
                return make_result(&raw const const_nan) as pg_sys::Numeric; /* Inf + -Inf */
            } else {
                return make_result(&raw const const_pinf) as pg_sys::Numeric;
            }
        }
        if NUMERIC_IS_NINF(num1) {
            if NUMERIC_IS_PINF(num2) {
                return make_result(&raw const const_nan) as pg_sys::Numeric; /* -Inf + Inf */
            } else {
                return make_result(&raw const const_ninf) as pg_sys::Numeric;
            }
        }
        /* by here, num1 must be finite, so num2 is not */
        if NUMERIC_IS_PINF(num2) {
            return make_result(&raw const const_pinf) as pg_sys::Numeric;
        }
        Assert!(NUMERIC_IS_NINF(num2));
        return make_result(&raw const const_ninf) as pg_sys::Numeric;
    }

    /*
     * Unpack the values, let add_var() compute the result and return it.
     */
    init_var_from_num(num1, &raw mut arg1);
    init_var_from_num(num2, &raw mut arg2);

    init_var(&raw mut result);
    /* PERF: the result digits go to a stack buffer, see scratch_digitbuf_alloc() */
    /* PERF: left uninitialized: the kernels write every digit they use */
    let mut scratch: MaybeUninit<[NumericDigit; NUMERIC_SCRATCH_DIGITS]> = MaybeUninit::uninit();
    add_var_sb(
        &raw const arg1,
        &raw const arg2,
        &raw mut result,
        scratch.as_mut_ptr() as *mut NumericDigit,
        NUMERIC_SCRATCH_DIGITS as c_int,
    );

    res = make_result_safe(&raw const result, escontext);

    free_var(&raw mut result);

    res as pg_sys::Numeric
}

/*
 * numeric_sub() -
 *
 *	Subtract one numeric from another
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_sub(fcinfo: FunctionCallInfo) -> Datum {
    /* PERF: small operands, see small_numeric_read() */
    if let Some(res) =
        small_numeric_addsub(PG_GETARG_DATUM(fcinfo, 0), PG_GETARG_DATUM(fcinfo, 1), true)
    {
        return res;
    }
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num1: pg_sys::Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0) as pg_sys::Numeric;
    let mut argbuf1 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num2: pg_sys::Numeric = numeric_arg_local(fcinfo, 1, &raw mut argbuf1) as pg_sys::Numeric;
    let res: pg_sys::Numeric;

    res = numeric_sub_safe(num1, num2, null_mut());

    NumericGetDatum(res)
}

/*
 * numeric_sub_safe() -
 *
 *	Internal version of numeric_sub() with support for soft error reporting.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_sub_safe(
    num1: pg_sys::Numeric,
    num2: pg_sys::Numeric,
    escontext: *mut Node,
) -> pg_sys::Numeric {
    let num1: Numeric = num1 as Numeric;
    let num2: Numeric = num2 as Numeric;
    let mut arg1: NumericVar = zeroed(); /* uninitialized in the C */
    let mut arg2: NumericVar = zeroed(); /* uninitialized in the C */
    let mut result: NumericVar = zeroed(); /* uninitialized in the C */
    let res: Numeric;

    /*
     * Handle NaN and infinities
     */
    if NUMERIC_IS_SPECIAL(num1) || NUMERIC_IS_SPECIAL(num2) {
        if NUMERIC_IS_NAN(num1) || NUMERIC_IS_NAN(num2) {
            return make_result(&raw const const_nan) as pg_sys::Numeric;
        }
        if NUMERIC_IS_PINF(num1) {
            if NUMERIC_IS_PINF(num2) {
                return make_result(&raw const const_nan) as pg_sys::Numeric; /* Inf - Inf */
            } else {
                return make_result(&raw const const_pinf) as pg_sys::Numeric;
            }
        }
        if NUMERIC_IS_NINF(num1) {
            if NUMERIC_IS_NINF(num2) {
                return make_result(&raw const const_nan) as pg_sys::Numeric; /* -Inf - -Inf */
            } else {
                return make_result(&raw const const_ninf) as pg_sys::Numeric;
            }
        }
        /* by here, num1 must be finite, so num2 is not */
        if NUMERIC_IS_PINF(num2) {
            return make_result(&raw const const_ninf) as pg_sys::Numeric;
        }
        Assert!(NUMERIC_IS_NINF(num2));
        return make_result(&raw const const_pinf) as pg_sys::Numeric;
    }

    /*
     * Unpack the values, let sub_var() compute the result and return it.
     */
    init_var_from_num(num1, &raw mut arg1);
    init_var_from_num(num2, &raw mut arg2);

    init_var(&raw mut result);
    /* PERF: the result digits go to a stack buffer, see scratch_digitbuf_alloc() */
    /* PERF: left uninitialized: the kernels write every digit they use */
    let mut scratch: MaybeUninit<[NumericDigit; NUMERIC_SCRATCH_DIGITS]> = MaybeUninit::uninit();
    sub_var_sb(
        &raw const arg1,
        &raw const arg2,
        &raw mut result,
        scratch.as_mut_ptr() as *mut NumericDigit,
        NUMERIC_SCRATCH_DIGITS as c_int,
    );

    res = make_result_safe(&raw const result, escontext);

    free_var(&raw mut result);

    res as pg_sys::Numeric
}

/*
 * numeric_mul() -
 *
 *	Calculate the product of two numerics
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_mul(fcinfo: FunctionCallInfo) -> Datum {
    /* PERF: small operands, see small_numeric_read() */
    if let Some(res) = small_numeric_mul(PG_GETARG_DATUM(fcinfo, 0), PG_GETARG_DATUM(fcinfo, 1)) {
        /* numeric_mul() returns NULL if the context already holds a soft error */
        if unlikely(SOFT_ERROR_OCCURRED((*fcinfo).context)) {
            PG_RETURN_NULL!(fcinfo);
        }
        return res;
    }
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num1: pg_sys::Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0) as pg_sys::Numeric;
    let mut argbuf1 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num2: pg_sys::Numeric = numeric_arg_local(fcinfo, 1, &raw mut argbuf1) as pg_sys::Numeric;
    let res: pg_sys::Numeric;

    res = numeric_mul_safe(num1, num2, (*fcinfo).context);

    if unlikely(SOFT_ERROR_OCCURRED((*fcinfo).context)) {
        PG_RETURN_NULL!(fcinfo);
    }

    NumericGetDatum(res)
}

/*
 * numeric_mul_safe() -
 *
 *	Internal version of numeric_mul() with support for soft error reporting.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_mul_safe(
    num1: pg_sys::Numeric,
    num2: pg_sys::Numeric,
    escontext: *mut Node,
) -> pg_sys::Numeric {
    let num1: Numeric = num1 as Numeric;
    let num2: Numeric = num2 as Numeric;
    let mut arg1: NumericVar = zeroed(); /* uninitialized in the C */
    let mut arg2: NumericVar = zeroed(); /* uninitialized in the C */
    let mut result: NumericVar = zeroed(); /* uninitialized in the C */
    let res: Numeric;

    /*
     * Handle NaN and infinities
     */
    if NUMERIC_IS_SPECIAL(num1) || NUMERIC_IS_SPECIAL(num2) {
        if NUMERIC_IS_NAN(num1) || NUMERIC_IS_NAN(num2) {
            return make_result(&raw const const_nan) as pg_sys::Numeric;
        }
        if NUMERIC_IS_PINF(num1) {
            match numeric_sign_internal(num2) {
                0 => {
                    return make_result(&raw const const_nan) as pg_sys::Numeric; /* Inf * 0 */
                }
                1 => {
                    return make_result(&raw const const_pinf) as pg_sys::Numeric;
                }
                -1 => {
                    return make_result(&raw const const_ninf) as pg_sys::Numeric;
                }
                /* the C's switch has no other case */
                _ => {}
            }
            Assert!(false);
        }
        if NUMERIC_IS_NINF(num1) {
            match numeric_sign_internal(num2) {
                0 => {
                    return make_result(&raw const const_nan) as pg_sys::Numeric; /* -Inf * 0 */
                }
                1 => {
                    return make_result(&raw const const_ninf) as pg_sys::Numeric;
                }
                -1 => {
                    return make_result(&raw const const_pinf) as pg_sys::Numeric;
                }
                _ => {}
            }
            Assert!(false);
        }
        /* by here, num1 must be finite, so num2 is not */
        if NUMERIC_IS_PINF(num2) {
            match numeric_sign_internal(num1) {
                0 => {
                    return make_result(&raw const const_nan) as pg_sys::Numeric; /* 0 * Inf */
                }
                1 => {
                    return make_result(&raw const const_pinf) as pg_sys::Numeric;
                }
                -1 => {
                    return make_result(&raw const const_ninf) as pg_sys::Numeric;
                }
                _ => {}
            }
            Assert!(false);
        }
        Assert!(NUMERIC_IS_NINF(num2));
        match numeric_sign_internal(num1) {
            0 => {
                return make_result(&raw const const_nan) as pg_sys::Numeric; /* 0 * -Inf */
            }
            1 => {
                return make_result(&raw const const_ninf) as pg_sys::Numeric;
            }
            -1 => {
                return make_result(&raw const const_pinf) as pg_sys::Numeric;
            }
            _ => {}
        }
        Assert!(false);
    }

    /*
     * Unpack the values, let mul_var() compute the result and return it.
     * Unlike add_var() and sub_var(), mul_var() will round its result. In the
     * case of numeric_mul(), which is invoked for the * operator on numerics,
     * we request exact representation for the product (rscale = sum(dscale of
     * arg1, dscale of arg2)).  If the exact result has more digits after the
     * decimal point than can be stored in a numeric, we round it.  Rounding
     * after computing the exact result ensures that the final result is
     * correctly rounded (rounding in mul_var() using a truncated product
     * would not guarantee this).
     */
    init_var_from_num(num1, &raw mut arg1);
    init_var_from_num(num2, &raw mut arg2);

    init_var(&raw mut result);
    /*
     * PERF: mul_var() hands operands with rscale = the sum of their dscales
     * and a shorter one of one to six digits to mul_var_short(); do the same
     * here, giving it a stack buffer for the result digits (see
     * scratch_digitbuf_alloc()).  Every other case is mul_var() as in 19.0.
     */
    /* PERF: left uninitialized: the kernels write every digit they use */
    let mut scratch: MaybeUninit<[NumericDigit; NUMERIC_SCRATCH_DIGITS]> = MaybeUninit::uninit();
    {
        let (short1, short2): (*const NumericVar, *const NumericVar) =
            if arg1.ndigits > arg2.ndigits {
                (&raw const arg2, &raw const arg1)
            } else {
                (&raw const arg1, &raw const arg2)
            };
        if (*short1).ndigits >= 1 && (*short1).ndigits <= 6 {
            mul_var_short_sb(
                short1,
                short2,
                &raw mut result,
                scratch.as_mut_ptr() as *mut NumericDigit,
                NUMERIC_SCRATCH_DIGITS as c_int,
            );
        } else {
            mul_var(
                &raw const arg1,
                &raw const arg2,
                &raw mut result,
                arg1.dscale.wrapping_add(arg2.dscale),
            );
        }
    }

    if result.dscale > NUMERIC_DSCALE_MAX {
        round_var(&raw mut result, NUMERIC_DSCALE_MAX);
    }

    res = make_result_safe(&raw const result, escontext);

    free_var(&raw mut result);

    res as pg_sys::Numeric
}

/*
 * numeric_div() -
 *
 *	Divide one numeric into another
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_div(fcinfo: FunctionCallInfo) -> Datum {
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num1: pg_sys::Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0) as pg_sys::Numeric;
    let mut argbuf1 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num2: pg_sys::Numeric = numeric_arg_local(fcinfo, 1, &raw mut argbuf1) as pg_sys::Numeric;
    let res: pg_sys::Numeric;

    res = numeric_div_safe(num1, num2, null_mut());

    NumericGetDatum(res)
}

/*
 * numeric_div_safe() -
 *
 *	Internal version of numeric_div() with support for soft error reporting.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_div_safe(
    num1: pg_sys::Numeric,
    num2: pg_sys::Numeric,
    escontext: *mut Node,
) -> pg_sys::Numeric {
    pg_func!(numeric_div_safe);
    let num1: Numeric = num1 as Numeric;
    let num2: Numeric = num2 as Numeric;
    let mut arg1: NumericVar = zeroed(); /* uninitialized in the C */
    let mut arg2: NumericVar = zeroed(); /* uninitialized in the C */
    let mut result: NumericVar = zeroed(); /* uninitialized in the C */
    let res: Numeric;
    let rscale: c_int;

    /* each "goto division_by_zero" is a "break 'division_by_zero" */
    'division_by_zero: {
        /*
         * Handle NaN and infinities
         */
        if NUMERIC_IS_SPECIAL(num1) || NUMERIC_IS_SPECIAL(num2) {
            if NUMERIC_IS_NAN(num1) || NUMERIC_IS_NAN(num2) {
                return make_result(&raw const const_nan) as pg_sys::Numeric;
            }
            if NUMERIC_IS_PINF(num1) {
                if NUMERIC_IS_SPECIAL(num2) {
                    return make_result(&raw const const_nan) as pg_sys::Numeric; /* Inf / [-]Inf */
                }
                match numeric_sign_internal(num2) {
                    0 => {
                        break 'division_by_zero;
                    }
                    1 => {
                        return make_result(&raw const const_pinf) as pg_sys::Numeric;
                    }
                    -1 => {
                        return make_result(&raw const const_ninf) as pg_sys::Numeric;
                    }
                    /* the C's switch has no other case */
                    _ => {}
                }
                Assert!(false);
            }
            if NUMERIC_IS_NINF(num1) {
                if NUMERIC_IS_SPECIAL(num2) {
                    return make_result(&raw const const_nan) as pg_sys::Numeric; /* -Inf / [-]Inf */
                }
                match numeric_sign_internal(num2) {
                    0 => {
                        break 'division_by_zero;
                    }
                    1 => {
                        return make_result(&raw const const_ninf) as pg_sys::Numeric;
                    }
                    -1 => {
                        return make_result(&raw const const_pinf) as pg_sys::Numeric;
                    }
                    _ => {}
                }
                Assert!(false);
            }
            /* by here, num1 must be finite, so num2 is not */

            /*
             * POSIX would have us return zero or minus zero if num1 is zero, and
             * otherwise throw an underflow error.  But the numeric type doesn't
             * really do underflow, so let's just return zero.
             */
            return make_result(&raw const const_zero) as pg_sys::Numeric;
        }

        /*
         * Unpack the arguments
         */
        init_var_from_num(num1, &raw mut arg1);
        init_var_from_num(num2, &raw mut arg2);

        init_var(&raw mut result);

        /*
         * Select scale for division result
         */
        rscale = select_div_scale(&raw const arg1, &raw const arg2);

        /* Check for division by zero */
        if arg2.ndigits == 0 || *arg2.digits.add(0) == 0 {
            break 'division_by_zero;
        }

        /*
         * Do the divide and return the result
         */
        /*
         * PERF: div_var() hands a divisor of one or two digits to
         * div_var_int(); do the same here, giving it a stack buffer for the
         * result digits (see scratch_digitbuf_alloc()).  The divisor is
         * nonzero (checked above), as div_var() checks first.
         */
        /* PERF: left uninitialized: the kernels write every digit they use */
        let mut scratch: MaybeUninit<[NumericDigit; NUMERIC_SCRATCH_DIGITS]> =
            MaybeUninit::uninit();
        if arg2.ndigits <= 2 {
            let mut idivisor: c_int;
            let mut idivisor_weight: c_int;

            idivisor = *arg2.digits.add(0) as c_int;
            idivisor_weight = arg2.weight;
            if arg2.ndigits == 2 {
                idivisor = idivisor
                    .wrapping_mul(NBASE)
                    .wrapping_add(*arg2.digits.add(1) as c_int);
                idivisor_weight = idivisor_weight.wrapping_sub(1);
            }
            if arg2.sign == NUMERIC_NEG {
                idivisor = idivisor.wrapping_neg();
            }

            div_var_int_sb(
                &raw const arg1,
                idivisor,
                idivisor_weight,
                &raw mut result,
                rscale,
                true,
                scratch.as_mut_ptr() as *mut NumericDigit,
                NUMERIC_SCRATCH_DIGITS as c_int,
            );
        } else {
            div_var(
                &raw const arg1,
                &raw const arg2,
                &raw mut result,
                rscale,
                true,
                true,
            );
        }

        res = make_result_safe(&raw const result, escontext);

        free_var(&raw mut result);

        return res as pg_sys::Numeric;
    }

    /* division_by_zero: */
    ereturn!(
        escontext,
        null_mut(),
        errcode(ERRCODE_DIVISION_BY_ZERO),
        errmsg!("division by zero")
    );
}

/*
 * numeric_div_trunc() -
 *
 *	Divide one numeric into another, truncating the result to an integer
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_div_trunc(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(numeric_div_trunc);
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num1: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let mut argbuf1 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num2: Numeric = numeric_arg_local(fcinfo, 1, &raw mut argbuf1);
    let mut arg1: NumericVar = zeroed(); /* uninitialized in the C */
    let mut arg2: NumericVar = zeroed(); /* uninitialized in the C */
    let mut result: NumericVar = zeroed(); /* uninitialized in the C */
    let res: Numeric;

    /*
     * Handle NaN and infinities
     */
    if NUMERIC_IS_SPECIAL(num1) || NUMERIC_IS_SPECIAL(num2) {
        if NUMERIC_IS_NAN(num1) || NUMERIC_IS_NAN(num2) {
            return NumericGetDatum(make_result(&raw const const_nan) as pg_sys::Numeric);
        }
        if NUMERIC_IS_PINF(num1) {
            if NUMERIC_IS_SPECIAL(num2) {
                /* Inf / [-]Inf */
                return NumericGetDatum(make_result(&raw const const_nan) as pg_sys::Numeric);
            }
            match numeric_sign_internal(num2) {
                0 => {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DIVISION_BY_ZERO),
                        errmsg!("division by zero")
                    );
                }
                1 => {
                    return NumericGetDatum(make_result(&raw const const_pinf) as pg_sys::Numeric);
                }
                -1 => {
                    return NumericGetDatum(make_result(&raw const const_ninf) as pg_sys::Numeric);
                }
                /* the C's switch has no other case */
                _ => {}
            }
            Assert!(false);
        }
        if NUMERIC_IS_NINF(num1) {
            if NUMERIC_IS_SPECIAL(num2) {
                /* -Inf / [-]Inf */
                return NumericGetDatum(make_result(&raw const const_nan) as pg_sys::Numeric);
            }
            match numeric_sign_internal(num2) {
                0 => {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DIVISION_BY_ZERO),
                        errmsg!("division by zero")
                    );
                }
                1 => {
                    return NumericGetDatum(make_result(&raw const const_ninf) as pg_sys::Numeric);
                }
                -1 => {
                    return NumericGetDatum(make_result(&raw const const_pinf) as pg_sys::Numeric);
                }
                _ => {}
            }
            Assert!(false);
        }
        /* by here, num1 must be finite, so num2 is not */

        /*
         * POSIX would have us return zero or minus zero if num1 is zero, and
         * otherwise throw an underflow error.  But the numeric type doesn't
         * really do underflow, so let's just return zero.
         */
        return NumericGetDatum(make_result(&raw const const_zero) as pg_sys::Numeric);
    }

    /*
     * Unpack the arguments
     */
    init_var_from_num(num1, &raw mut arg1);
    init_var_from_num(num2, &raw mut arg2);

    init_var(&raw mut result);

    /*
     * Do the divide and return the result
     */
    div_var(
        &raw const arg1,
        &raw const arg2,
        &raw mut result,
        0,
        false,
        true,
    );

    res = make_result(&raw const result);

    free_var(&raw mut result);

    NumericGetDatum(res as pg_sys::Numeric)
}

/*
 * numeric_mod() -
 *
 *	Calculate the modulo of two numerics
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_mod(fcinfo: FunctionCallInfo) -> Datum {
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num1: pg_sys::Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0) as pg_sys::Numeric;
    let mut argbuf1 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num2: pg_sys::Numeric = numeric_arg_local(fcinfo, 1, &raw mut argbuf1) as pg_sys::Numeric;
    let res: pg_sys::Numeric;

    res = numeric_mod_safe(num1, num2, null_mut());

    NumericGetDatum(res)
}

/*
 * numeric_mod_safe() -
 *
 *	Internal version of numeric_mod() with support for soft error reporting.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_mod_safe(
    num1: pg_sys::Numeric,
    num2: pg_sys::Numeric,
    escontext: *mut Node,
) -> pg_sys::Numeric {
    pg_func!(numeric_mod_safe);
    let num1: Numeric = num1 as Numeric;
    let num2: Numeric = num2 as Numeric;
    let res: Numeric;
    let mut arg1: NumericVar = zeroed(); /* uninitialized in the C */
    let mut arg2: NumericVar = zeroed(); /* uninitialized in the C */
    let mut result: NumericVar = zeroed(); /* uninitialized in the C */

    /* each "goto division_by_zero" is a "break 'division_by_zero" */
    'division_by_zero: {
        /*
         * Handle NaN and infinities.  We follow POSIX fmod() on this, except that
         * POSIX treats x-is-infinite and y-is-zero identically, raising EDOM and
         * returning NaN.  We choose to throw error only for y-is-zero.
         */
        if NUMERIC_IS_SPECIAL(num1) || NUMERIC_IS_SPECIAL(num2) {
            if NUMERIC_IS_NAN(num1) || NUMERIC_IS_NAN(num2) {
                return make_result(&raw const const_nan) as pg_sys::Numeric;
            }
            if NUMERIC_IS_INF(num1) {
                if numeric_sign_internal(num2) == 0 {
                    break 'division_by_zero;
                }

                /* Inf % any nonzero = NaN */
                return make_result(&raw const const_nan) as pg_sys::Numeric;
            }
            /* num2 must be [-]Inf; result is num1 regardless of sign of num2 */
            return duplicate_numeric(num1) as pg_sys::Numeric;
        }

        init_var_from_num(num1, &raw mut arg1);
        init_var_from_num(num2, &raw mut arg2);

        init_var(&raw mut result);

        /* Check for division by zero */
        if arg2.ndigits == 0 || *arg2.digits.add(0) == 0 {
            break 'division_by_zero;
        }

        mod_var(&raw const arg1, &raw const arg2, &raw mut result);

        res = make_result_safe(&raw const result, escontext);

        free_var(&raw mut result);

        return res as pg_sys::Numeric;
    }

    /* division_by_zero: */
    ereturn!(
        escontext,
        null_mut(),
        errcode(ERRCODE_DIVISION_BY_ZERO),
        errmsg!("division by zero")
    );
}

/*
 * numeric_inc() -
 *
 *	Increment a number by one
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_inc(fcinfo: FunctionCallInfo) -> Datum {
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let mut arg: NumericVar = zeroed(); /* uninitialized in the C */
    let res: Numeric;

    /*
     * Handle NaN and infinities
     */
    if NUMERIC_IS_SPECIAL(num) {
        return NumericGetDatum(duplicate_numeric(num) as pg_sys::Numeric);
    }

    /*
     * Compute the result and return it
     */
    init_var_from_num(num, &raw mut arg);

    add_var(&raw const arg, &raw const const_one, &raw mut arg);

    res = make_result(&raw const arg);

    free_var(&raw mut arg);

    NumericGetDatum(res as pg_sys::Numeric)
}

/*
 * numeric_smaller() -
 *
 *	Return the smaller of two numbers
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_smaller(fcinfo: FunctionCallInfo) -> Datum {
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num1: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let mut argbuf1 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num2: Numeric = numeric_arg_local(fcinfo, 1, &raw mut argbuf1);

    /*
     * Use cmp_numerics so that this will agree with the comparison operators,
     * particularly as regards comparisons involving NaN.
     */
    if cmp_numerics(num1, num2) < 0 {
        NumericGetDatum(numeric_arg_escape(num1, &raw mut argbuf0) as pg_sys::Numeric)
    } else {
        NumericGetDatum(numeric_arg_escape(num2, &raw mut argbuf1) as pg_sys::Numeric)
    }
}

/*
 * numeric_larger() -
 *
 *	Return the larger of two numbers
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_larger(fcinfo: FunctionCallInfo) -> Datum {
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num1: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let mut argbuf1 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num2: Numeric = numeric_arg_local(fcinfo, 1, &raw mut argbuf1);

    /*
     * Use cmp_numerics so that this will agree with the comparison operators,
     * particularly as regards comparisons involving NaN.
     */
    if cmp_numerics(num1, num2) > 0 {
        NumericGetDatum(numeric_arg_escape(num1, &raw mut argbuf0) as pg_sys::Numeric)
    } else {
        NumericGetDatum(numeric_arg_escape(num2, &raw mut argbuf1) as pg_sys::Numeric)
    }
}

/* ----------------------------------------------------------------------
 *
 * Advanced math functions
 *
 * ----------------------------------------------------------------------
 */

/*
 * numeric_gcd() -
 *
 *	Calculate the greatest common divisor of two numerics
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_gcd(fcinfo: FunctionCallInfo) -> Datum {
    let num1: Numeric = PG_GETARG_NUMERIC(fcinfo, 0) as Numeric;
    let num2: Numeric = PG_GETARG_NUMERIC(fcinfo, 1) as Numeric;
    let mut arg1: NumericVar = zeroed(); /* uninitialized in the C */
    let mut arg2: NumericVar = zeroed(); /* uninitialized in the C */
    let mut result: NumericVar = zeroed(); /* uninitialized in the C */
    let res: Numeric;

    /*
     * Handle NaN and infinities: we consider the result to be NaN in all such
     * cases.
     */
    if NUMERIC_IS_SPECIAL(num1) || NUMERIC_IS_SPECIAL(num2) {
        return NumericGetDatum(make_result(&raw const const_nan) as pg_sys::Numeric);
    }

    /*
     * Unpack the arguments
     */
    init_var_from_num(num1, &raw mut arg1);
    init_var_from_num(num2, &raw mut arg2);

    init_var(&raw mut result);

    /*
     * Find the GCD and return the result
     */
    gcd_var(&raw const arg1, &raw const arg2, &raw mut result);

    res = make_result(&raw const result);

    free_var(&raw mut result);

    NumericGetDatum(res as pg_sys::Numeric)
}

/*
 * numeric_lcm() -
 *
 *	Calculate the least common multiple of two numerics
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_lcm(fcinfo: FunctionCallInfo) -> Datum {
    let num1: Numeric = PG_GETARG_NUMERIC(fcinfo, 0) as Numeric;
    let num2: Numeric = PG_GETARG_NUMERIC(fcinfo, 1) as Numeric;
    let mut arg1: NumericVar = zeroed(); /* uninitialized in the C */
    let mut arg2: NumericVar = zeroed(); /* uninitialized in the C */
    let mut result: NumericVar = zeroed(); /* uninitialized in the C */
    let res: Numeric;

    /*
     * Handle NaN and infinities: we consider the result to be NaN in all such
     * cases.
     */
    if NUMERIC_IS_SPECIAL(num1) || NUMERIC_IS_SPECIAL(num2) {
        return NumericGetDatum(make_result(&raw const const_nan) as pg_sys::Numeric);
    }

    /*
     * Unpack the arguments
     */
    init_var_from_num(num1, &raw mut arg1);
    init_var_from_num(num2, &raw mut arg2);

    init_var(&raw mut result);

    /*
     * Compute the result using lcm(x, y) = abs(x / gcd(x, y) * y), returning
     * zero if either input is zero.
     *
     * Note that the division is guaranteed to be exact, returning an integer
     * result, so the LCM is an integral multiple of both x and y.  A display
     * scale of Min(x.dscale, y.dscale) would be sufficient to represent it,
     * but as with other numeric functions, we choose to return a result whose
     * display scale is no smaller than either input.
     */
    if arg1.ndigits == 0 || arg2.ndigits == 0 {
        set_var_from_var(&raw const const_zero, &raw mut result);
    } else {
        gcd_var(&raw const arg1, &raw const arg2, &raw mut result);
        div_var(
            &raw const arg1,
            &raw const result,
            &raw mut result,
            0,
            false,
            true,
        );
        mul_var(
            &raw const arg2,
            &raw const result,
            &raw mut result,
            arg2.dscale,
        );
        result.sign = NUMERIC_POS;
    }

    result.dscale = Max(arg1.dscale, arg2.dscale);

    res = make_result(&raw const result);

    free_var(&raw mut result);

    NumericGetDatum(res as pg_sys::Numeric)
}

/*
 * numeric_fac()
 *
 * Compute factorial
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_fac(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(numeric_fac);
    let mut num: int64 = PG_GETARG_INT64(fcinfo, 0);
    let res: Numeric;
    let mut fact: NumericVar = zeroed(); /* uninitialized in the C */
    let mut result: NumericVar = zeroed(); /* uninitialized in the C */

    if num < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("factorial of a negative number is undefined")
        );
    }
    if num <= 1 {
        res = make_result(&raw const const_one);
        return NumericGetDatum(res as pg_sys::Numeric);
    }
    /* Fail immediately if the result would overflow */
    if num > 32177 {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("value overflows numeric format")
        );
    }

    init_var(&raw mut fact);
    init_var(&raw mut result);

    int64_to_numericvar(num, &raw mut result);

    /* num is between 2 and 32177 here, so the loop arithmetic cannot wrap */
    num -= 1;
    while num > 1 {
        /* this loop can take awhile, so allow it to be interrupted */
        CHECK_FOR_INTERRUPTS();

        int64_to_numericvar(num, &raw mut fact);

        mul_var(&raw const result, &raw const fact, &raw mut result, 0);
        num -= 1;
    }

    res = make_result(&raw const result);

    free_var(&raw mut fact);
    free_var(&raw mut result);

    NumericGetDatum(res as pg_sys::Numeric)
}

/*
 * numeric_sqrt() -
 *
 *	Compute the square root of a numeric.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_sqrt(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(numeric_sqrt);
    let num: Numeric = PG_GETARG_NUMERIC(fcinfo, 0) as Numeric;
    let res: Numeric;
    let mut arg: NumericVar = zeroed(); /* uninitialized in the C */
    let mut result: NumericVar = zeroed(); /* uninitialized in the C */
    let sweight: c_int;
    let mut rscale: c_int;

    /*
     * Handle NaN and infinities
     */
    if NUMERIC_IS_SPECIAL(num) {
        /* error should match that in sqrt_var() */
        if NUMERIC_IS_NINF(num) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_ARGUMENT_FOR_POWER_FUNCTION),
                errmsg!("cannot take square root of a negative number")
            );
        }
        /* For NAN or PINF, just duplicate the input */
        return NumericGetDatum(duplicate_numeric(num) as pg_sys::Numeric);
    }

    /*
     * Unpack the argument and determine the result scale.  We choose a scale
     * to give at least NUMERIC_MIN_SIG_DIGITS significant digits; but in any
     * case not less than the input's dscale.
     */
    init_var_from_num(num, &raw mut arg);

    init_var(&raw mut result);

    /*
     * Assume the input was normalized, so arg.weight is accurate.  The result
     * then has at least sweight = floor(arg.weight * DEC_DIGITS / 2 + 1)
     * digits before the decimal point.  When DEC_DIGITS is even, we can save
     * a few cycles, since the division is exact and there is no need to round
     * towards negative infinity.
     */
    /*
     * #if DEC_DIGITS == ((DEC_DIGITS / 2) * 2): a test of a constant, so an
     * "if" on it, with both branches compiled (port/RULES.md, section 4).
     */
    if DEC_DIGITS == ((DEC_DIGITS / 2) * 2) {
        sweight = arg.weight.wrapping_mul(DEC_DIGITS) / 2 + 1;
    } else {
        if arg.weight >= 0 {
            sweight = arg.weight.wrapping_mul(DEC_DIGITS) / 2 + 1;
        } else {
            sweight = 1 - (1 - arg.weight.wrapping_mul(DEC_DIGITS)) / 2;
        }
    }

    rscale = NUMERIC_MIN_SIG_DIGITS.wrapping_sub(sweight);
    rscale = Max(rscale, arg.dscale);
    rscale = Max(rscale, NUMERIC_MIN_DISPLAY_SCALE);
    rscale = Min(rscale, NUMERIC_MAX_DISPLAY_SCALE);

    /*
     * Let sqrt_var() do the calculation and return the result.
     */
    sqrt_var(&raw const arg, &raw mut result, rscale);

    res = make_result(&raw const result);

    free_var(&raw mut result);

    NumericGetDatum(res as pg_sys::Numeric)
}

/*
 * numeric_exp() -
 *
 *	Raise e to the power of x
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_exp(fcinfo: FunctionCallInfo) -> Datum {
    let num: Numeric = PG_GETARG_NUMERIC(fcinfo, 0) as Numeric;
    let res: Numeric;
    let mut arg: NumericVar = zeroed(); /* uninitialized in the C */
    let mut result: NumericVar = zeroed(); /* uninitialized in the C */
    let mut rscale: c_int;
    let mut val: c_double;

    /*
     * Handle NaN and infinities
     */
    if NUMERIC_IS_SPECIAL(num) {
        /* Per POSIX, exp(-Inf) is zero */
        if NUMERIC_IS_NINF(num) {
            return NumericGetDatum(make_result(&raw const const_zero) as pg_sys::Numeric);
        }
        /* For NAN or PINF, just duplicate the input */
        return NumericGetDatum(duplicate_numeric(num) as pg_sys::Numeric);
    }

    /*
     * Unpack the argument and determine the result scale.  We choose a scale
     * to give at least NUMERIC_MIN_SIG_DIGITS significant digits; but in any
     * case not less than the input's dscale.
     */
    init_var_from_num(num, &raw mut arg);

    init_var(&raw mut result);

    /* convert input to float8, ignoring overflow */
    val = numericvar_to_double_no_overflow(&raw const arg);

    /*
     * log10(result) = num * log10(e), so this is approximately the decimal
     * weight of the result:
     */
    /*
     * The C's literal, which is not exactly LOG10_E: the product must be the
     * one the C computes.
     */
    #[allow(clippy::approx_constant)]
    {
        val *= 0.434294481903252;
    }

    /* limit to something that won't cause integer overflow */
    /* the int limits are converted to double, as in the C's Max and Min */
    val = Max(val, -NUMERIC_MAX_RESULT_SCALE as c_double);
    val = Min(val, NUMERIC_MAX_RESULT_SCALE as c_double);

    /*
     * The two limits keep val within [-2000, 2000] (a NaN would fail the
     * Max's comparison and become -2000), so the conversion is in range.
     */
    rscale = NUMERIC_MIN_SIG_DIGITS - (val as c_int);
    rscale = Max(rscale, arg.dscale);
    rscale = Max(rscale, NUMERIC_MIN_DISPLAY_SCALE);
    rscale = Min(rscale, NUMERIC_MAX_DISPLAY_SCALE);

    /*
     * Let exp_var() do the calculation and return the result.
     */
    exp_var(&raw const arg, &raw mut result, rscale);

    res = make_result(&raw const result);

    free_var(&raw mut result);

    NumericGetDatum(res as pg_sys::Numeric)
}

/*
 * numeric_ln() -
 *
 *	Compute the natural logarithm of x
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_ln(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(numeric_ln);
    let num: Numeric = PG_GETARG_NUMERIC(fcinfo, 0) as Numeric;
    let res: Numeric;
    let mut arg: NumericVar = zeroed(); /* uninitialized in the C */
    let mut result: NumericVar = zeroed(); /* uninitialized in the C */
    let ln_dweight: c_int;
    let mut rscale: c_int;

    /*
     * Handle NaN and infinities
     */
    if NUMERIC_IS_SPECIAL(num) {
        if NUMERIC_IS_NINF(num) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_ARGUMENT_FOR_LOG),
                errmsg!("cannot take logarithm of a negative number")
            );
        }
        /* For NAN or PINF, just duplicate the input */
        return NumericGetDatum(duplicate_numeric(num) as pg_sys::Numeric);
    }

    init_var_from_num(num, &raw mut arg);
    init_var(&raw mut result);

    /* Estimated dweight of logarithm */
    ln_dweight = estimate_ln_dweight(&raw const arg);

    rscale = NUMERIC_MIN_SIG_DIGITS.wrapping_sub(ln_dweight);
    rscale = Max(rscale, arg.dscale);
    rscale = Max(rscale, NUMERIC_MIN_DISPLAY_SCALE);
    rscale = Min(rscale, NUMERIC_MAX_DISPLAY_SCALE);

    ln_var(&raw const arg, &raw mut result, rscale);

    res = make_result(&raw const result);

    free_var(&raw mut result);

    NumericGetDatum(res as pg_sys::Numeric)
}

/*
 * numeric_log() -
 *
 *	Compute the logarithm of x in a given base
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_log(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(numeric_log);
    let num1: Numeric = PG_GETARG_NUMERIC(fcinfo, 0) as Numeric;
    let num2: Numeric = PG_GETARG_NUMERIC(fcinfo, 1) as Numeric;
    let res: Numeric;
    let mut arg1: NumericVar = zeroed(); /* uninitialized in the C */
    let mut arg2: NumericVar = zeroed(); /* uninitialized in the C */
    let mut result: NumericVar = zeroed(); /* uninitialized in the C */

    /*
     * Handle NaN and infinities
     */
    if NUMERIC_IS_SPECIAL(num1) || NUMERIC_IS_SPECIAL(num2) {
        let sign1: c_int;
        let sign2: c_int;

        if NUMERIC_IS_NAN(num1) || NUMERIC_IS_NAN(num2) {
            return NumericGetDatum(make_result(&raw const const_nan) as pg_sys::Numeric);
        }
        /* fail on negative inputs including -Inf, as log_var would */
        sign1 = numeric_sign_internal(num1);
        sign2 = numeric_sign_internal(num2);
        if sign1 < 0 || sign2 < 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_ARGUMENT_FOR_LOG),
                errmsg!("cannot take logarithm of a negative number")
            );
        }
        /* fail on zero inputs, as log_var would */
        if sign1 == 0 || sign2 == 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_ARGUMENT_FOR_LOG),
                errmsg!("cannot take logarithm of zero")
            );
        }
        if NUMERIC_IS_PINF(num1) {
            /* log(Inf, Inf) reduces to Inf/Inf, so it's NaN */
            if NUMERIC_IS_PINF(num2) {
                return NumericGetDatum(make_result(&raw const const_nan) as pg_sys::Numeric);
            }
            /* log(Inf, finite-positive) is zero (we don't throw underflow) */
            return NumericGetDatum(make_result(&raw const const_zero) as pg_sys::Numeric);
        }
        Assert!(NUMERIC_IS_PINF(num2));
        /* log(finite-positive, Inf) is Inf */
        return NumericGetDatum(make_result(&raw const const_pinf) as pg_sys::Numeric);
    }

    /*
     * Initialize things
     */
    init_var_from_num(num1, &raw mut arg1);
    init_var_from_num(num2, &raw mut arg2);
    init_var(&raw mut result);

    /*
     * Call log_var() to compute and return the result; note it handles scale
     * selection itself.
     */
    log_var(&raw const arg1, &raw const arg2, &raw mut result);

    res = make_result(&raw const result);

    free_var(&raw mut result);

    NumericGetDatum(res as pg_sys::Numeric)
}

/*
 * numeric_power() -
 *
 *	Raise x to the power of y
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_power(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(numeric_power);
    let num1: Numeric = PG_GETARG_NUMERIC(fcinfo, 0) as Numeric;
    let num2: Numeric = PG_GETARG_NUMERIC(fcinfo, 1) as Numeric;
    let res: Numeric;
    let mut arg1: NumericVar = zeroed(); /* uninitialized in the C */
    let mut arg2: NumericVar = zeroed(); /* uninitialized in the C */
    let mut result: NumericVar = zeroed(); /* uninitialized in the C */
    let sign1: c_int;
    let sign2: c_int;

    /*
     * Handle NaN and infinities
     */
    if NUMERIC_IS_SPECIAL(num1) || NUMERIC_IS_SPECIAL(num2) {
        /*
         * We follow the POSIX spec for pow(3), which says that NaN ^ 0 = 1,
         * and 1 ^ NaN = 1, while all other cases with NaN inputs yield NaN
         * (with no error).
         */
        if NUMERIC_IS_NAN(num1) {
            if !NUMERIC_IS_SPECIAL(num2) {
                init_var_from_num(num2, &raw mut arg2);
                if cmp_var(&raw const arg2, &raw const const_zero) == 0 {
                    return NumericGetDatum(make_result(&raw const const_one) as pg_sys::Numeric);
                }
            }
            return NumericGetDatum(make_result(&raw const const_nan) as pg_sys::Numeric);
        }
        if NUMERIC_IS_NAN(num2) {
            if !NUMERIC_IS_SPECIAL(num1) {
                init_var_from_num(num1, &raw mut arg1);
                if cmp_var(&raw const arg1, &raw const const_one) == 0 {
                    return NumericGetDatum(make_result(&raw const const_one) as pg_sys::Numeric);
                }
            }
            return NumericGetDatum(make_result(&raw const const_nan) as pg_sys::Numeric);
        }
        /* At least one input is infinite, but error rules still apply */
        sign1 = numeric_sign_internal(num1);
        sign2 = numeric_sign_internal(num2);
        if sign1 == 0 && sign2 < 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_ARGUMENT_FOR_POWER_FUNCTION),
                errmsg!("zero raised to a negative power is undefined")
            );
        }
        if sign1 < 0 && !numeric_is_integral(num2) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_ARGUMENT_FOR_POWER_FUNCTION),
                errmsg!("a negative number raised to a non-integer power yields a complex result")
            );
        }

        /*
         * POSIX gives this series of rules for pow(3) with infinite inputs:
         *
         * For any value of y, if x is +1, 1.0 shall be returned.
         */
        if !NUMERIC_IS_SPECIAL(num1) {
            init_var_from_num(num1, &raw mut arg1);
            if cmp_var(&raw const arg1, &raw const const_one) == 0 {
                return NumericGetDatum(make_result(&raw const const_one) as pg_sys::Numeric);
            }
        }

        /*
         * For any value of x, if y is [-]0, 1.0 shall be returned.
         */
        if sign2 == 0 {
            return NumericGetDatum(make_result(&raw const const_one) as pg_sys::Numeric);
        }

        /*
         * For any odd integer value of y > 0, if x is [-]0, [-]0 shall be
         * returned.  For y > 0 and not an odd integer, if x is [-]0, +0 shall
         * be returned.  (Since we don't deal in minus zero, we need not
         * distinguish these two cases.)
         */
        if sign1 == 0 && sign2 > 0 {
            return NumericGetDatum(make_result(&raw const const_zero) as pg_sys::Numeric);
        }

        /*
         * If x is -1, and y is [-]Inf, 1.0 shall be returned.
         *
         * For |x| < 1, if y is -Inf, +Inf shall be returned.
         *
         * For |x| > 1, if y is -Inf, +0 shall be returned.
         *
         * For |x| < 1, if y is +Inf, +0 shall be returned.
         *
         * For |x| > 1, if y is +Inf, +Inf shall be returned.
         */
        if NUMERIC_IS_INF(num2) {
            let abs_x_gt_one: bool;

            if NUMERIC_IS_SPECIAL(num1) {
                abs_x_gt_one = true; /* x is either Inf or -Inf */
            } else {
                init_var_from_num(num1, &raw mut arg1);
                if cmp_var(&raw const arg1, &raw const const_minus_one) == 0 {
                    return NumericGetDatum(make_result(&raw const const_one) as pg_sys::Numeric);
                }
                arg1.sign = NUMERIC_POS; /* now arg1 = abs(x) */
                abs_x_gt_one = cmp_var(&raw const arg1, &raw const const_one) > 0;
            }
            if abs_x_gt_one == (sign2 > 0) {
                return NumericGetDatum(make_result(&raw const const_pinf) as pg_sys::Numeric);
            } else {
                return NumericGetDatum(make_result(&raw const const_zero) as pg_sys::Numeric);
            }
        }

        /*
         * For y < 0, if x is +Inf, +0 shall be returned.
         *
         * For y > 0, if x is +Inf, +Inf shall be returned.
         */
        if NUMERIC_IS_PINF(num1) {
            if sign2 > 0 {
                return NumericGetDatum(make_result(&raw const const_pinf) as pg_sys::Numeric);
            } else {
                return NumericGetDatum(make_result(&raw const const_zero) as pg_sys::Numeric);
            }
        }

        Assert!(NUMERIC_IS_NINF(num1));

        /*
         * For y an odd integer < 0, if x is -Inf, -0 shall be returned.  For
         * y < 0 and not an odd integer, if x is -Inf, +0 shall be returned.
         * (Again, we need not distinguish these two cases.)
         */
        if sign2 < 0 {
            return NumericGetDatum(make_result(&raw const const_zero) as pg_sys::Numeric);
        }

        /*
         * For y an odd integer > 0, if x is -Inf, -Inf shall be returned. For
         * y > 0 and not an odd integer, if x is -Inf, +Inf shall be returned.
         */
        init_var_from_num(num2, &raw mut arg2);
        /* the int16 digit is promoted to int for the & */
        if arg2.ndigits > 0
            && arg2.ndigits == arg2.weight.wrapping_add(1)
            && (*arg2.digits.offset((arg2.ndigits - 1) as isize) as c_int & 1) != 0
        {
            return NumericGetDatum(make_result(&raw const const_ninf) as pg_sys::Numeric);
        } else {
            return NumericGetDatum(make_result(&raw const const_pinf) as pg_sys::Numeric);
        }
    }

    /*
     * The SQL spec requires that we emit a particular SQLSTATE error code for
     * certain error conditions.  Specifically, we don't return a
     * divide-by-zero error code for 0 ^ -1.  Raising a negative number to a
     * non-integer power must produce the same error code, but that case is
     * handled in power_var().
     */
    sign1 = numeric_sign_internal(num1);
    sign2 = numeric_sign_internal(num2);

    if sign1 == 0 && sign2 < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_ARGUMENT_FOR_POWER_FUNCTION),
            errmsg!("zero raised to a negative power is undefined")
        );
    }

    /*
     * Initialize things
     */
    init_var(&raw mut result);
    init_var_from_num(num1, &raw mut arg1);
    init_var_from_num(num2, &raw mut arg2);

    /*
     * Call power_var() to compute and return the result; note it handles
     * scale selection itself.
     */
    power_var(&raw const arg1, &raw const arg2, &raw mut result);

    res = make_result(&raw const result);

    free_var(&raw mut result);

    NumericGetDatum(res as pg_sys::Numeric)
}

/*
 * numeric_scale() -
 *
 *	Returns the scale, i.e. the count of decimal digits in the fractional part
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_scale(fcinfo: FunctionCallInfo) -> Datum {
    let num: Numeric = PG_GETARG_NUMERIC(fcinfo, 0) as Numeric;

    if NUMERIC_IS_SPECIAL(num) {
        PG_RETURN_NULL!(fcinfo);
    }

    Int32GetDatum(NUMERIC_DSCALE(num))
}

/*
 * Calculate minimum scale for value.
 */
unsafe fn get_min_scale(var: *mut NumericVar) -> c_int {
    let mut min_scale: c_int;
    let mut last_digit_pos: c_int;

    /*
     * Ordinarily, the input value will be "stripped" so that the last
     * NumericDigit is nonzero.  But we don't want to get into an infinite
     * loop if it isn't, so explicitly find the last nonzero digit.
     */
    last_digit_pos = (*var).ndigits - 1;
    while last_digit_pos >= 0 && *(*var).digits.offset(last_digit_pos as isize) == 0 {
        last_digit_pos -= 1;
    }

    if last_digit_pos >= 0 {
        /* compute min_scale assuming that last ndigit has no zeroes */
        min_scale = last_digit_pos
            .wrapping_sub((*var).weight)
            .wrapping_mul(DEC_DIGITS);

        /*
         * We could get a negative result if there are no digits after the
         * decimal point.  In this case the min_scale must be zero.
         */
        if min_scale > 0 {
            /*
             * Reduce min_scale if trailing digit(s) in last NumericDigit are
             * zero.
             */
            let mut last_digit: NumericDigit = *(*var).digits.offset(last_digit_pos as isize);

            /*
             * The int16 digit is promoted to int for the % and the /, and the
             * quotient converted back; the digit is nonzero, so the loop ends.
             */
            while last_digit as c_int % 10 == 0 {
                min_scale -= 1;
                last_digit = (last_digit as c_int / 10) as NumericDigit;
            }
        } else {
            min_scale = 0;
        }
    } else {
        min_scale = 0; /* result if input is zero */
    }

    min_scale
}

/*
 * Returns minimum scale required to represent supplied value without loss.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_min_scale(fcinfo: FunctionCallInfo) -> Datum {
    let num: Numeric = PG_GETARG_NUMERIC(fcinfo, 0) as Numeric;
    let mut arg: NumericVar = zeroed(); /* uninitialized in the C */
    let min_scale: c_int;

    if NUMERIC_IS_SPECIAL(num) {
        PG_RETURN_NULL!(fcinfo);
    }

    init_var_from_num(num, &raw mut arg);
    min_scale = get_min_scale(&raw mut arg);
    free_var(&raw mut arg);

    Int32GetDatum(min_scale)
}

/*
 * Reduce scale of numeric value to represent supplied value without loss.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_trim_scale(fcinfo: FunctionCallInfo) -> Datum {
    let num: Numeric = PG_GETARG_NUMERIC(fcinfo, 0) as Numeric;
    let res: Numeric;
    let mut result: NumericVar = zeroed(); /* uninitialized in the C */

    if NUMERIC_IS_SPECIAL(num) {
        return NumericGetDatum(duplicate_numeric(num) as pg_sys::Numeric);
    }

    init_var_from_num(num, &raw mut result);
    result.dscale = get_min_scale(&raw mut result);
    res = make_result(&raw const result);
    free_var(&raw mut result);

    NumericGetDatum(res as pg_sys::Numeric)
}

/*
 * Return a random numeric value in the range [rmin, rmax].
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn random_numeric(
    state: *mut pg_prng_state,
    rmin: pg_sys::Numeric,
    rmax: pg_sys::Numeric,
) -> pg_sys::Numeric {
    pg_func!(random_numeric);
    let rmin: Numeric = rmin as Numeric;
    let rmax: Numeric = rmax as Numeric;
    let mut rmin_var: NumericVar = zeroed(); /* uninitialized in the C */
    let mut rmax_var: NumericVar = zeroed(); /* uninitialized in the C */
    let mut result: NumericVar = zeroed(); /* uninitialized in the C */
    let res: Numeric;

    /* Range bounds must not be NaN/infinity */
    if NUMERIC_IS_SPECIAL(rmin) {
        if NUMERIC_IS_NAN(rmin) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("lower bound cannot be NaN")
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("lower bound cannot be infinity")
            );
        }
    }
    if NUMERIC_IS_SPECIAL(rmax) {
        if NUMERIC_IS_NAN(rmax) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("upper bound cannot be NaN")
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("upper bound cannot be infinity")
            );
        }
    }

    /* Return a random value in the range [rmin, rmax] */
    init_var_from_num(rmin, &raw mut rmin_var);
    init_var_from_num(rmax, &raw mut rmax_var);

    init_var(&raw mut result);

    random_var(
        state,
        &raw const rmin_var,
        &raw const rmax_var,
        &raw mut result,
    );

    res = make_result(&raw const result);

    free_var(&raw mut result);

    res as pg_sys::Numeric
}

/* ----------------------------------------------------------------------
 *
 * Type conversion functions
 *
 * ----------------------------------------------------------------------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int64_to_numeric(val: int64) -> pg_sys::Numeric {
    let res: Numeric;
    let mut result: NumericVar = zeroed(); /* uninitialized in the C */

    init_var(&raw mut result);

    int64_to_numericvar(val, &raw mut result);

    res = make_result(&raw const result);

    free_var(&raw mut result);

    res as pg_sys::Numeric
}

/*
 * Convert val1/(10**log10val2) to numeric.  This is much faster than normal
 * numeric division.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int64_div_fast_to_numeric(
    val1: int64,
    log10val2: c_int,
) -> pg_sys::Numeric {
    let res: Numeric;
    let mut result: NumericVar = zeroed(); /* uninitialized in the C */
    let rscale: c_int;
    let mut w: c_int;
    let mut m: c_int;

    init_var(&raw mut result);

    /* result scale */
    rscale = if log10val2 < 0 { 0 } else { log10val2 };

    /* how much to decrease the weight by */
    w = log10val2 / DEC_DIGITS;
    /* how much is left to divide by */
    m = log10val2 % DEC_DIGITS;
    if m < 0 {
        m += DEC_DIGITS;
        w -= 1;
    }

    /*
     * If there is anything left to divide by (10^m with 0 < m < DEC_DIGITS),
     * multiply the dividend by 10^(DEC_DIGITS - m), and shift the weight by
     * one more.
     */
    if m > 0 {
        /*
         * #if DEC_DIGITS == 4
         * 		static const int pow10[] = {1, 10, 100, 1000};
         * #elif DEC_DIGITS == 2
         * 		static const int pow10[] = {1, 10};
         * #elif DEC_DIGITS == 1
         * 		static const int pow10[] = {1};
         * #else
         * #error unsupported NBASE
         * #endif
         *
         * The DEC_DIGITS == 4 branch, the one compiled (see NBASE above).
         */
        static pow10: [c_int; 4] = [1, 10, 100, 1000];
        /* 0 < m < DEC_DIGITS here, so the index is within pow10 */
        let factor: int64 = *pow10.as_ptr().offset((DEC_DIGITS - m) as isize) as int64;
        let mut new_val1: int64 = 0; /* set by pg_mul_s64_overflow */

        /* StaticAssertDecl(lengthof(pow10) == DEC_DIGITS, "mismatch with DEC_DIGITS"); */
        const _: () = assert!(
            pow10.len() == DEC_DIGITS as usize,
            "mismatch with DEC_DIGITS"
        );

        if unlikely(pg_mul_s64_overflow(val1, factor, &raw mut new_val1)) {
            /* do the multiplication using 128-bit integers */
            let mut tmp: INT128;

            tmp = int64_to_int128(0);
            int128_add_int64_mul_int64(&raw mut tmp, val1, factor);

            int128_to_numericvar(tmp, &raw mut result);
        } else {
            int64_to_numericvar(new_val1, &raw mut result);
        }

        w += 1;
    } else {
        int64_to_numericvar(val1, &raw mut result);
    }

    result.weight = result.weight.wrapping_sub(w);
    result.dscale = rscale;

    res = make_result(&raw const result);

    free_var(&raw mut result);

    res as pg_sys::Numeric
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4_numeric(fcinfo: FunctionCallInfo) -> Datum {
    let val: int32 = PG_GETARG_INT32(fcinfo, 0);

    NumericGetDatum(int64_to_numeric(val as int64))
}

/*
 * Internal version of numeric_int4() with support for soft error reporting.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_int4_safe(num: pg_sys::Numeric, escontext: *mut Node) -> int32 {
    pg_func!(numeric_int4_safe);
    let num: Numeric = num as Numeric;
    let mut x: NumericVar = zeroed(); /* uninitialized in the C */
    let mut result: int32 = 0; /* set by numericvar_to_int32 */

    if NUMERIC_IS_SPECIAL(num) {
        if NUMERIC_IS_NAN(num) {
            ereturn!(
                escontext,
                0,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot convert NaN to %s", c"integer".as_ptr())
            );
        } else {
            ereturn!(
                escontext,
                0,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot convert infinity to %s", c"integer".as_ptr())
            );
        }
    }

    /* Convert to variable format, then convert to int4 */
    init_var_from_num(num, &raw mut x);

    if !numericvar_to_int32(&raw const x, &raw mut result) {
        ereturn!(
            escontext,
            0,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("integer out of range")
        );
    }

    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_int4(fcinfo: FunctionCallInfo) -> Datum {
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num: pg_sys::Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0) as pg_sys::Numeric;
    let result: int32;

    result = numeric_int4_safe(num, (*fcinfo).context);

    if unlikely(SOFT_ERROR_OCCURRED((*fcinfo).context)) {
        PG_RETURN_NULL!(fcinfo);
    }

    Int32GetDatum(result)
}

/*
 * Given a NumericVar, convert it to an int32. If the NumericVar
 * exceeds the range of an int32, false is returned, otherwise true is returned.
 * The input NumericVar is *not* free'd.
 */
unsafe fn numericvar_to_int32(var: *const NumericVar, result: *mut int32) -> bool {
    let mut val: int64 = 0; /* set by numericvar_to_int64 */

    if !numericvar_to_int64(var, &raw mut val) {
        return false;
    }

    /* the int limits are converted to int64 for the comparisons */
    if unlikely(val < PG_INT32_MIN as int64) || unlikely(val > PG_INT32_MAX as int64) {
        return false;
    }

    /* Down-convert to int4 */
    *result = val as int32;

    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8_numeric(fcinfo: FunctionCallInfo) -> Datum {
    let val: int64 = PG_GETARG_INT64(fcinfo, 0);

    NumericGetDatum(int64_to_numeric(val))
}

/*
 * Internal version of numeric_int8() with support for soft error reporting.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_int8_safe(num: pg_sys::Numeric, escontext: *mut Node) -> int64 {
    pg_func!(numeric_int8_safe);
    let num: Numeric = num as Numeric;
    let mut x: NumericVar = zeroed(); /* uninitialized in the C */
    let mut result: int64 = 0; /* set by numericvar_to_int64 */

    if NUMERIC_IS_SPECIAL(num) {
        if NUMERIC_IS_NAN(num) {
            ereturn!(
                escontext,
                0,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot convert NaN to %s", c"bigint".as_ptr())
            );
        } else {
            ereturn!(
                escontext,
                0,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot convert infinity to %s", c"bigint".as_ptr())
            );
        }
    }

    /* Convert to variable format, then convert to int8 */
    init_var_from_num(num, &raw mut x);

    if !numericvar_to_int64(&raw const x, &raw mut result) {
        ereturn!(
            escontext,
            0,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }

    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_int8(fcinfo: FunctionCallInfo) -> Datum {
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num: pg_sys::Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0) as pg_sys::Numeric;
    let result: int64;

    result = numeric_int8_safe(num, (*fcinfo).context);

    if unlikely(SOFT_ERROR_OCCURRED((*fcinfo).context)) {
        PG_RETURN_NULL!(fcinfo);
    }

    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2_numeric(fcinfo: FunctionCallInfo) -> Datum {
    let val: int16 = PG_GETARG_INT16(fcinfo, 0);

    NumericGetDatum(int64_to_numeric(val as int64))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_int2(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(numeric_int2);
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let mut x: NumericVar = zeroed(); /* uninitialized in the C */
    let mut val: int64 = 0; /* set by numericvar_to_int64 */
    let result: int16;

    if NUMERIC_IS_SPECIAL(num) {
        if NUMERIC_IS_NAN(num) {
            ereturn!(
                (*fcinfo).context,
                0 as Datum,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot convert NaN to %s", c"smallint".as_ptr())
            );
        } else {
            ereturn!(
                (*fcinfo).context,
                0 as Datum,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot convert infinity to %s", c"smallint".as_ptr())
            );
        }
    }

    /* Convert to variable format and thence to int8 */
    init_var_from_num(num, &raw mut x);

    if !numericvar_to_int64(&raw const x, &raw mut val) {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("smallint out of range")
        );
    }

    /* the int limits are converted to int64 for the comparisons */
    if unlikely(val < PG_INT16_MIN as int64) || unlikely(val > PG_INT16_MAX as int64) {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("smallint out of range")
        );
    }

    /* Down-convert to int2 */
    result = val as int16;

    Int16GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float8_numeric(fcinfo: FunctionCallInfo) -> Datum {
    let val: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let res: Numeric;
    let mut result: NumericVar = zeroed(); /* uninitialized in the C */
    /* uninitialized in the C; snprintf() fills it */
    let mut buf: [c_char; (DBL_DIG + 100) as usize] = [0; (DBL_DIG + 100) as usize];
    let mut endptr: *const c_char = null(); /* set by set_var_from_str */

    if isnan(val) != 0 {
        return NumericGetDatum(make_result(&raw const const_nan) as pg_sys::Numeric);
    }

    if isinf(val) != 0 {
        /* the int 0 is converted to double for the comparison */
        if val < 0 as c_double {
            return NumericGetDatum(make_result(&raw const const_ninf) as pg_sys::Numeric);
        } else {
            return NumericGetDatum(make_result(&raw const const_pinf) as pg_sys::Numeric);
        }
    }

    snprintf!(buf.as_mut_ptr(), size_of_val(&buf), "%.*g", DBL_DIG, val);

    init_var(&raw mut result);

    /* Assume we need not worry about leading/trailing spaces */
    if !set_var_from_str(
        buf.as_ptr(),
        buf.as_ptr(),
        &raw mut result,
        &raw mut endptr,
        (*fcinfo).context,
    ) {
        PG_RETURN_NULL!(fcinfo);
    }

    res = make_result(&raw const result);

    free_var(&raw mut result);

    NumericGetDatum(res as pg_sys::Numeric)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_float8(fcinfo: FunctionCallInfo) -> Datum {
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let tmp: *mut c_char;
    let mut result: Datum = 0; /* uninitialized in the C; DirectInputFunctionCallSafe() sets it */

    if NUMERIC_IS_SPECIAL(num) {
        if NUMERIC_IS_PINF(num) {
            return Float8GetDatum(get_float8_infinity());
        } else if NUMERIC_IS_NINF(num) {
            return Float8GetDatum(-get_float8_infinity());
        } else {
            return Float8GetDatum(get_float8_nan());
        }
    }

    tmp = DatumGetCString(DirectFunctionCall1(
        numeric_out,
        NumericGetDatum(num as pg_sys::Numeric),
    ));
    if !DirectInputFunctionCallSafe(
        Some(float8in),
        tmp,
        InvalidOid,
        -1,
        (*fcinfo).context,
        &raw mut result,
    ) {
        pfree(tmp as *mut c_void);
        PG_RETURN_NULL!(fcinfo);
    }

    result
}

/*
 * Convert numeric to float8; if out of range, return +/- HUGE_VAL
 *
 * (internal helper function, not directly callable from SQL)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_float8_no_overflow(fcinfo: FunctionCallInfo) -> Datum {
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let val: c_double;

    if NUMERIC_IS_SPECIAL(num) {
        if NUMERIC_IS_PINF(num) {
            val = HUGE_VAL;
        } else if NUMERIC_IS_NINF(num) {
            val = -HUGE_VAL;
        } else {
            val = get_float8_nan();
        }
    } else {
        let mut x: NumericVar = zeroed(); /* uninitialized in the C */

        init_var_from_num(num, &raw mut x);
        val = numericvar_to_double_no_overflow(&raw const x);
    }

    Float8GetDatum(val)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float4_numeric(fcinfo: FunctionCallInfo) -> Datum {
    let val: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let res: Numeric;
    let mut result: NumericVar = zeroed(); /* uninitialized in the C */
    /* uninitialized in the C; snprintf() fills it */
    let mut buf: [c_char; (FLT_DIG + 100) as usize] = [0; (FLT_DIG + 100) as usize];
    let mut endptr: *const c_char = null(); /* set by set_var_from_str */

    /* isnan() and isinf() of a float: the conversion to double is exact */
    if isnan(val as c_double) != 0 {
        return NumericGetDatum(make_result(&raw const const_nan) as pg_sys::Numeric);
    }

    if isinf(val as c_double) != 0 {
        /* the int 0 is converted to float for the comparison */
        if val < 0 as float4 {
            return NumericGetDatum(make_result(&raw const const_ninf) as pg_sys::Numeric);
        } else {
            return NumericGetDatum(make_result(&raw const const_pinf) as pg_sys::Numeric);
        }
    }

    /* the float is promoted to double, as a variadic argument */
    snprintf!(
        buf.as_mut_ptr(),
        size_of_val(&buf),
        "%.*g",
        FLT_DIG,
        val as c_double
    );

    init_var(&raw mut result);

    /* Assume we need not worry about leading/trailing spaces */
    if !set_var_from_str(
        buf.as_ptr(),
        buf.as_ptr(),
        &raw mut result,
        &raw mut endptr,
        (*fcinfo).context,
    ) {
        PG_RETURN_NULL!(fcinfo);
    }

    res = make_result(&raw const result);

    free_var(&raw mut result);

    NumericGetDatum(res as pg_sys::Numeric)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_float4(fcinfo: FunctionCallInfo) -> Datum {
    let mut argbuf0 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
    let num: Numeric = numeric_arg_local(fcinfo, 0, &raw mut argbuf0);
    let tmp: *mut c_char;
    let mut result: Datum = 0; /* uninitialized in the C; DirectInputFunctionCallSafe() sets it */

    if NUMERIC_IS_SPECIAL(num) {
        if NUMERIC_IS_PINF(num) {
            return Float4GetDatum(get_float4_infinity());
        } else if NUMERIC_IS_NINF(num) {
            return Float4GetDatum(-get_float4_infinity());
        } else {
            return Float4GetDatum(get_float4_nan());
        }
    }

    tmp = DatumGetCString(DirectFunctionCall1(
        numeric_out,
        NumericGetDatum(num as pg_sys::Numeric),
    ));

    if !DirectInputFunctionCallSafe(
        Some(float4in),
        tmp,
        InvalidOid,
        -1,
        (*fcinfo).context,
        &raw mut result,
    ) {
        pfree(tmp as *mut c_void);
        PG_RETURN_NULL!(fcinfo);
    }

    pfree(tmp as *mut c_void);

    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_pg_lsn(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(numeric_pg_lsn);
    let num: Numeric = PG_GETARG_NUMERIC(fcinfo, 0) as Numeric;
    let mut x: NumericVar = zeroed(); /* uninitialized in the C */
    let mut result: XLogRecPtr = 0; /* set by numericvar_to_uint64 */

    if NUMERIC_IS_SPECIAL(num) {
        if NUMERIC_IS_NAN(num) {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot convert NaN to %s", c"pg_lsn".as_ptr())
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot convert infinity to %s", c"pg_lsn".as_ptr())
            );
        }
    }

    /* Convert to variable format and thence to pg_lsn */
    init_var_from_num(num, &raw mut x);

    if !numericvar_to_uint64(&raw const x, &raw mut result as *mut uint64) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("pg_lsn out of range")
        );
    }

    LSNGetDatum(result)
}

/* ----------------------------------------------------------------------
 *
 * Aggregate functions
 *
 * The transition datatype for all these aggregates is declared as INTERNAL.
 * Actually, it's a pointer to a NumericAggState allocated in the aggregate
 * context.  The digit buffers for the NumericVars will be there too.
 *
 * For integer inputs, some aggregates use special-purpose 64-bit or 128-bit
 * integer based transition datatypes to speed up calculations.
 *
 * ----------------------------------------------------------------------
 */

#[repr(C)]
struct NumericAggState {
    calcSumX2: bool,            /* if true, calculate sumX2 */
    agg_context: MemoryContext, /* context we're calculating in */
    N: int64,                   /* count of processed numbers */
    sumX: NumericSumAccum,      /* sum of processed numbers */
    sumX2: NumericSumAccum,     /* sum of squares of processed numbers */
    maxScale: c_int,            /* maximum scale seen so far */
    maxScaleCount: int64,       /* number of values seen with maximum scale */
    /* These counts are *not* included in N!  Use NA_TOTAL_COUNT() as needed */
    NaNcount: int64,  /* count of NaN values */
    pInfcount: int64, /* count of +Inf values */
    nInfcount: int64, /* count of -Inf values */
}

/*
 * #define NA_TOTAL_COUNT(na) \
 *	((na)->N + (na)->NaNcount + (na)->pInfcount + (na)->nInfcount)
 *
 * Computed in int64, wrapping, left to right.
 */
#[inline(always)]
unsafe fn NA_TOTAL_COUNT(na: *mut NumericAggState) -> int64 {
    (*na)
        .N
        .wrapping_add((*na).NaNcount)
        .wrapping_add((*na).pInfcount)
        .wrapping_add((*na).nInfcount)
}

/*
 * Prepare state data for a numeric aggregate function that needs to compute
 * sum, count and optionally sum of squares of the input.
 */
unsafe fn makeNumericAggState(fcinfo: FunctionCallInfo, calcSumX2: bool) -> *mut NumericAggState {
    pg_func!(makeNumericAggState);
    let state: *mut NumericAggState;
    let mut agg_context: MemoryContext = null_mut(); /* set by AggCheckCallContext */
    let old_context: MemoryContext;

    if AggCheckCallContext(fcinfo, &raw mut agg_context) == 0 {
        elog!(ERROR, "aggregate function called in non-aggregate context");
    }

    old_context = MemoryContextSwitchTo(agg_context);

    state = palloc0_object::<NumericAggState>();
    (*state).calcSumX2 = calcSumX2;
    (*state).agg_context = agg_context;

    MemoryContextSwitchTo(old_context);

    state
}

/*
 * Like makeNumericAggState(), but allocate the state in the current memory
 * context.
 */
unsafe fn makeNumericAggStateCurrentContext(calcSumX2: bool) -> *mut NumericAggState {
    let state: *mut NumericAggState;

    state = palloc0_object::<NumericAggState>();
    (*state).calcSumX2 = calcSumX2;
    (*state).agg_context = CurrentMemoryContext;

    state
}

/*
 * Accumulate a new input value for numeric aggregate functions.
 */
unsafe fn do_numeric_accum(state: *mut NumericAggState, newval: Numeric) {
    let mut X: NumericVar = zeroed(); /* uninitialized in the C */
    let mut X2: NumericVar = zeroed(); /* uninitialized in the C */
    let old_context: MemoryContext;

    /* Count NaN/infinity inputs separately from all else */
    if NUMERIC_IS_SPECIAL(newval) {
        if NUMERIC_IS_PINF(newval) {
            (*state).pInfcount = (*state).pInfcount.wrapping_add(1);
        } else if NUMERIC_IS_NINF(newval) {
            (*state).nInfcount = (*state).nInfcount.wrapping_add(1);
        } else {
            (*state).NaNcount = (*state).NaNcount.wrapping_add(1);
        }
        return;
    }

    /* load processed number in short-lived context */
    init_var_from_num(newval, &raw mut X);

    /*
     * Track the highest input dscale that we've seen, to support inverse
     * transitions (see do_numeric_discard).
     */
    if X.dscale > (*state).maxScale {
        (*state).maxScale = X.dscale;
        (*state).maxScaleCount = 1;
    } else if X.dscale == (*state).maxScale {
        (*state).maxScaleCount = (*state).maxScaleCount.wrapping_add(1);
    }

    /* if we need X^2, calculate that in short-lived context */
    if (*state).calcSumX2 {
        init_var(&raw mut X2);
        mul_var(
            &raw const X,
            &raw const X,
            &raw mut X2,
            X.dscale.wrapping_mul(2),
        );
    }

    /* The rest of this needs to work in the aggregate context */
    old_context = MemoryContextSwitchTo((*state).agg_context);

    (*state).N = (*state).N.wrapping_add(1);

    /* Accumulate sums */
    accum_sum_add(&raw mut (*state).sumX, &raw const X);

    if (*state).calcSumX2 {
        accum_sum_add(&raw mut (*state).sumX2, &raw const X2);
    }

    MemoryContextSwitchTo(old_context);
}

/*
 * PERF: do_numeric_accum() for a state without sumX2 and a finite value
 * that fits the accumulator as it is, read in place from the datum.
 *
 * 19.0 detoasts the value (a palloc'd copy of a short-header datum),
 * unpacks it with init_var_from_num(), updates maxScale and N, switches to
 * the aggregate context and calls accum_sum_add().  When no carry is due
 * (num_uncarried < NBASE - 1), the value's weight is below the
 * accumulator's, the carry digit is still free (have_carry_space) and the
 * value's digits end within the accumulator's (val_rscale <=
 * accum_rscale), accum_sum_rescale() allocates nothing and only raises
 * dscale, and accum_sum_add() adds the digits in place: that is all this
 * does, in the same order and with the same arithmetic, so the state is
 * the same.  The context switch is left out because nothing is allocated
 * in between.  Anything else returns false and takes the general path.
 */
#[inline(always)]
unsafe fn small_numeric_accum(state: *mut NumericAggState, d: Datum) -> bool {
    use core::ptr::read_unaligned as rd;
    let mut v = NumericView {
        digits: null(),
        ndigits: 0,
        weight: 0,
        dscale: 0,
        neg: false,
    };
    let accum: *mut NumericSumAccum = &raw mut (*state).sumX;

    if (*state).calcSumX2 || !numeric_view(d, &mut v) {
        return false;
    }
    let val_ndigits: c_int = v.ndigits as c_int;
    if (*accum).num_uncarried == NBASE - 1
        || v.weight >= (*accum).weight
        || !(*accum).have_carry_space
        || val_ndigits.wrapping_sub(v.weight).wrapping_sub(1)
            > (*accum)
                .ndigits
                .wrapping_sub((*accum).weight)
                .wrapping_sub(1)
    {
        return false;
    }

    /* do_numeric_accum() */
    if v.dscale > (*state).maxScale {
        (*state).maxScale = v.dscale;
        (*state).maxScaleCount = 1;
    } else if v.dscale == (*state).maxScale {
        (*state).maxScaleCount = (*state).maxScaleCount.wrapping_add(1);
    }
    (*state).N = (*state).N.wrapping_add(1);

    /* accum_sum_rescale(), with nothing to enlarge */
    if v.dscale > (*accum).dscale {
        (*accum).dscale = v.dscale;
    }

    /* accum_sum_add() */
    let accum_digits: *mut int32 = if v.neg {
        (*accum).neg_digits
    } else {
        (*accum).pos_digits
    };
    let mut i: c_int = (*accum).weight.wrapping_sub(v.weight);
    let mut val_i: c_int = 0;
    while val_i < val_ndigits {
        let dig: NumericDigit = rd(v.digits.add(2 * val_i as usize) as *const NumericDigit);
        *accum_digits.offset(i as isize) =
            (*accum_digits.offset(i as isize)).wrapping_add(dig as int32);
        i += 1;
        val_i += 1;
    }
    (*accum).num_uncarried = (*accum).num_uncarried.wrapping_add(1);
    true
}

/*
 * Attempt to remove an input value from the aggregated state.
 *
 * If the value cannot be removed then the function will return false; the
 * possible reasons for failing are described below.
 *
 * If we aggregate the values 1.01 and 2 then the result will be 3.01.
 * If we are then asked to un-aggregate the 1.01 then we must fail as we
 * won't be able to tell what the new aggregated value's dscale should be.
 * We don't want to return 2.00 (dscale = 2), since the sum's dscale would
 * have been zero if we'd really aggregated only 2.
 *
 * Note: alternatively, we could count the number of inputs with each possible
 * dscale (up to some sane limit).  Not yet clear if it's worth the trouble.
 */
unsafe fn do_numeric_discard(state: *mut NumericAggState, newval: Numeric) -> bool {
    let mut X: NumericVar = zeroed(); /* uninitialized in the C */
    let mut X2: NumericVar = zeroed(); /* uninitialized in the C */
    let old_context: MemoryContext;

    /* Count NaN/infinity inputs separately from all else */
    if NUMERIC_IS_SPECIAL(newval) {
        if NUMERIC_IS_PINF(newval) {
            (*state).pInfcount = (*state).pInfcount.wrapping_sub(1);
        } else if NUMERIC_IS_NINF(newval) {
            (*state).nInfcount = (*state).nInfcount.wrapping_sub(1);
        } else {
            (*state).NaNcount = (*state).NaNcount.wrapping_sub(1);
        }
        return true;
    }

    /* load processed number in short-lived context */
    init_var_from_num(newval, &raw mut X);

    /*
     * state->sumX's dscale is the maximum dscale of any of the inputs.
     * Removing the last input with that dscale would require us to recompute
     * the maximum dscale of the *remaining* inputs, which we cannot do unless
     * no more non-NaN inputs remain at all.  So we report a failure instead,
     * and force the aggregation to be redone from scratch.
     */
    if X.dscale == (*state).maxScale {
        if (*state).maxScaleCount > 1 || (*state).maxScale == 0 {
            /*
             * Some remaining inputs have same dscale, or dscale hasn't gotten
             * above zero anyway
             */
            (*state).maxScaleCount = (*state).maxScaleCount.wrapping_sub(1);
        } else if (*state).N == 1 {
            /* No remaining non-NaN inputs at all, so reset maxScale */
            (*state).maxScale = 0;
            (*state).maxScaleCount = 0;
        } else {
            /* Correct new maxScale is uncertain, must fail */
            return false;
        }
    }

    /* if we need X^2, calculate that in short-lived context */
    if (*state).calcSumX2 {
        init_var(&raw mut X2);
        mul_var(
            &raw const X,
            &raw const X,
            &raw mut X2,
            X.dscale.wrapping_mul(2),
        );
    }

    /* The rest of this needs to work in the aggregate context */
    old_context = MemoryContextSwitchTo((*state).agg_context);

    /*
     * if (state->N-- > 1): the value before the decrement is compared; the
     * decrement happens before either branch runs.
     */
    let N_before: int64 = (*state).N;
    (*state).N = N_before.wrapping_sub(1);
    if N_before > 1 {
        /* Negate X, to subtract it from the sum */
        X.sign = if X.sign == NUMERIC_POS {
            NUMERIC_NEG
        } else {
            NUMERIC_POS
        };
        accum_sum_add(&raw mut (*state).sumX, &raw const X);

        if (*state).calcSumX2 {
            /* Negate X^2. X^2 is always positive */
            X2.sign = NUMERIC_NEG;
            accum_sum_add(&raw mut (*state).sumX2, &raw const X2);
        }
    } else {
        /* Zero the sums */
        Assert!((*state).N == 0);

        accum_sum_reset(&raw mut (*state).sumX);
        if (*state).calcSumX2 {
            accum_sum_reset(&raw mut (*state).sumX2);
        }
    }

    MemoryContextSwitchTo(old_context);

    true
}

/*
 * Generic transition function for numeric aggregates that require sumX2.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_accum(fcinfo: FunctionCallInfo) -> Datum {
    let mut state: *mut NumericAggState;

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut NumericAggState
    };

    /* Create the state data on the first call */
    if state.is_null() {
        state = makeNumericAggState(fcinfo, true);
    }

    if !PG_ARGISNULL(fcinfo, 1) {
        let mut argbuf1 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
        do_numeric_accum(state, numeric_arg_local(fcinfo, 1, &raw mut argbuf1));
    }

    PointerGetDatum(state)
}

/*
 * Generic combine function for numeric aggregates which require sumX2
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_combine(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(numeric_combine);
    let mut state1: *mut NumericAggState;
    let state2: *mut NumericAggState;
    let mut agg_context: MemoryContext = null_mut(); /* set by AggCheckCallContext */
    let old_context: MemoryContext;

    if AggCheckCallContext(fcinfo, &raw mut agg_context) == 0 {
        elog!(ERROR, "aggregate function called in non-aggregate context");
    }

    state1 = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut NumericAggState
    };
    state2 = if PG_ARGISNULL(fcinfo, 1) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 1) as *mut NumericAggState
    };

    if state2.is_null() {
        /*
         * NULL state2 is easy, just return state1, which we know is already
         * in the agg_context
         */
        if state1.is_null() {
            PG_RETURN_NULL!(fcinfo);
        }
        return PointerGetDatum(state1);
    }

    /* manually copy all fields from state2 to state1 */
    if state1.is_null() {
        old_context = MemoryContextSwitchTo(agg_context);

        state1 = makeNumericAggStateCurrentContext(true);
        (*state1).N = (*state2).N;
        (*state1).NaNcount = (*state2).NaNcount;
        (*state1).pInfcount = (*state2).pInfcount;
        (*state1).nInfcount = (*state2).nInfcount;
        (*state1).maxScale = (*state2).maxScale;
        (*state1).maxScaleCount = (*state2).maxScaleCount;

        accum_sum_copy(&raw mut (*state1).sumX, &raw mut (*state2).sumX);
        accum_sum_copy(&raw mut (*state1).sumX2, &raw mut (*state2).sumX2);

        MemoryContextSwitchTo(old_context);

        return PointerGetDatum(state1);
    }

    (*state1).N = (*state1).N.wrapping_add((*state2).N);
    (*state1).NaNcount = (*state1).NaNcount.wrapping_add((*state2).NaNcount);
    (*state1).pInfcount = (*state1).pInfcount.wrapping_add((*state2).pInfcount);
    (*state1).nInfcount = (*state1).nInfcount.wrapping_add((*state2).nInfcount);

    if (*state2).N > 0 {
        /*
         * These are currently only needed for moving aggregates, but let's do
         * the right thing anyway...
         */
        if (*state2).maxScale > (*state1).maxScale {
            (*state1).maxScale = (*state2).maxScale;
            (*state1).maxScaleCount = (*state2).maxScaleCount;
        } else if (*state2).maxScale == (*state1).maxScale {
            (*state1).maxScaleCount = (*state1)
                .maxScaleCount
                .wrapping_add((*state2).maxScaleCount);
        }

        /* The rest of this needs to work in the aggregate context */
        old_context = MemoryContextSwitchTo(agg_context);

        /* Accumulate sums */
        accum_sum_combine(&raw mut (*state1).sumX, &raw mut (*state2).sumX);
        accum_sum_combine(&raw mut (*state1).sumX2, &raw mut (*state2).sumX2);

        MemoryContextSwitchTo(old_context);
    }
    PointerGetDatum(state1)
}

/*
 * Generic transition function for numeric aggregates that don't require sumX2.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_avg_accum(fcinfo: FunctionCallInfo) -> Datum {
    let mut state: *mut NumericAggState;

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut NumericAggState
    };

    /* Create the state data on the first call */
    if state.is_null() {
        state = makeNumericAggState(fcinfo, false);
    }

    if !PG_ARGISNULL(fcinfo, 1) && !small_numeric_accum(state, PG_GETARG_DATUM(fcinfo, 1)) {
        let mut argbuf1 = NumericArgBuf::new(); /* PERF: see numeric_arg_local() */
        do_numeric_accum(state, numeric_arg_local(fcinfo, 1, &raw mut argbuf1));
    }

    PointerGetDatum(state)
}

/*
 * Combine function for numeric aggregates which don't require sumX2
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_avg_combine(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(numeric_avg_combine);
    let mut state1: *mut NumericAggState;
    let state2: *mut NumericAggState;
    let mut agg_context: MemoryContext = null_mut(); /* set by AggCheckCallContext */
    let old_context: MemoryContext;

    if AggCheckCallContext(fcinfo, &raw mut agg_context) == 0 {
        elog!(ERROR, "aggregate function called in non-aggregate context");
    }

    state1 = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut NumericAggState
    };
    state2 = if PG_ARGISNULL(fcinfo, 1) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 1) as *mut NumericAggState
    };

    if state2.is_null() {
        /*
         * NULL state2 is easy, just return state1, which we know is already
         * in the agg_context
         */
        if state1.is_null() {
            PG_RETURN_NULL!(fcinfo);
        }
        return PointerGetDatum(state1);
    }

    /* manually copy all fields from state2 to state1 */
    if state1.is_null() {
        old_context = MemoryContextSwitchTo(agg_context);

        state1 = makeNumericAggStateCurrentContext(false);
        (*state1).N = (*state2).N;
        (*state1).NaNcount = (*state2).NaNcount;
        (*state1).pInfcount = (*state2).pInfcount;
        (*state1).nInfcount = (*state2).nInfcount;
        (*state1).maxScale = (*state2).maxScale;
        (*state1).maxScaleCount = (*state2).maxScaleCount;

        accum_sum_copy(&raw mut (*state1).sumX, &raw mut (*state2).sumX);

        MemoryContextSwitchTo(old_context);

        return PointerGetDatum(state1);
    }

    (*state1).N = (*state1).N.wrapping_add((*state2).N);
    (*state1).NaNcount = (*state1).NaNcount.wrapping_add((*state2).NaNcount);
    (*state1).pInfcount = (*state1).pInfcount.wrapping_add((*state2).pInfcount);
    (*state1).nInfcount = (*state1).nInfcount.wrapping_add((*state2).nInfcount);

    if (*state2).N > 0 {
        /*
         * These are currently only needed for moving aggregates, but let's do
         * the right thing anyway...
         */
        if (*state2).maxScale > (*state1).maxScale {
            (*state1).maxScale = (*state2).maxScale;
            (*state1).maxScaleCount = (*state2).maxScaleCount;
        } else if (*state2).maxScale == (*state1).maxScale {
            (*state1).maxScaleCount = (*state1)
                .maxScaleCount
                .wrapping_add((*state2).maxScaleCount);
        }

        /* The rest of this needs to work in the aggregate context */
        old_context = MemoryContextSwitchTo(agg_context);

        /* Accumulate sums */
        accum_sum_combine(&raw mut (*state1).sumX, &raw mut (*state2).sumX);

        MemoryContextSwitchTo(old_context);
    }
    PointerGetDatum(state1)
}

/*
 * numeric_avg_serialize
 *		Serialize NumericAggState for numeric aggregates that don't require
 *		sumX2.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_avg_serialize(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(numeric_avg_serialize);
    let state: *mut NumericAggState;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let result: *mut bytea;
    let mut tmp_var: NumericVar = zeroed(); /* uninitialized in the C */

    /* Ensure we disallow calling when not in aggregate context */
    if AggCheckCallContext(fcinfo, null_mut()) == 0 {
        elog!(ERROR, "aggregate function called in non-aggregate context");
    }

    state = PG_GETARG_POINTER(fcinfo, 0) as *mut NumericAggState;

    init_var(&raw mut tmp_var);

    pq_begintypsend(buf.as_mut_ptr());

    /* N */
    pq_sendint64(buf.as_mut_ptr(), (*state).N as uint64);

    /* sumX */
    accum_sum_final(&raw mut (*state).sumX, &raw mut tmp_var);
    numericvar_serialize(buf.as_mut_ptr(), &raw const tmp_var);

    /* maxScale */
    pq_sendint32(buf.as_mut_ptr(), (*state).maxScale as uint32);

    /* maxScaleCount */
    pq_sendint64(buf.as_mut_ptr(), (*state).maxScaleCount as uint64);

    /* NaNcount */
    pq_sendint64(buf.as_mut_ptr(), (*state).NaNcount as uint64);

    /* pInfcount */
    pq_sendint64(buf.as_mut_ptr(), (*state).pInfcount as uint64);

    /* nInfcount */
    pq_sendint64(buf.as_mut_ptr(), (*state).nInfcount as uint64);

    result = pq_endtypsend(buf.as_mut_ptr());

    free_var(&raw mut tmp_var);

    PointerGetDatum(result)
}

/*
 * numeric_avg_deserialize
 *		Deserialize bytea into NumericAggState for numeric aggregates that
 *		don't require sumX2.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_avg_deserialize(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(numeric_avg_deserialize);
    let sstate: *mut bytea;
    let result: *mut NumericAggState;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let mut tmp_var: NumericVar = zeroed(); /* uninitialized in the C */

    if AggCheckCallContext(fcinfo, null_mut()) == 0 {
        elog!(ERROR, "aggregate function called in non-aggregate context");
    }

    sstate = PG_GETARG_BYTEA_PP(fcinfo, 0);

    init_var(&raw mut tmp_var);

    /*
     * Initialize a StringInfo so that we can "receive" it using the standard
     * recv-function infrastructure.
     */
    initReadOnlyStringInfo(
        buf.as_mut_ptr(),
        VARDATA_ANY(sstate),
        VARSIZE_ANY_EXHDR(sstate) as c_int,
    );

    result = makeNumericAggStateCurrentContext(false);

    /* N */
    (*result).N = pq_getmsgint64(buf.as_mut_ptr());

    /* sumX */
    numericvar_deserialize(buf.as_mut_ptr(), &raw mut tmp_var);
    accum_sum_add(&raw mut (*result).sumX, &raw const tmp_var);

    /* maxScale */
    (*result).maxScale = pq_getmsgint(buf.as_mut_ptr(), 4) as c_int;

    /* maxScaleCount */
    (*result).maxScaleCount = pq_getmsgint64(buf.as_mut_ptr());

    /* NaNcount */
    (*result).NaNcount = pq_getmsgint64(buf.as_mut_ptr());

    /* pInfcount */
    (*result).pInfcount = pq_getmsgint64(buf.as_mut_ptr());

    /* nInfcount */
    (*result).nInfcount = pq_getmsgint64(buf.as_mut_ptr());

    pq_getmsgend(buf.as_mut_ptr());

    free_var(&raw mut tmp_var);

    PointerGetDatum(result)
}

/*
 * numeric_serialize
 *		Serialization function for NumericAggState for numeric aggregates that
 *		require sumX2.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_serialize(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(numeric_serialize);
    let state: *mut NumericAggState;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let result: *mut bytea;
    let mut tmp_var: NumericVar = zeroed(); /* uninitialized in the C */

    /* Ensure we disallow calling when not in aggregate context */
    if AggCheckCallContext(fcinfo, null_mut()) == 0 {
        elog!(ERROR, "aggregate function called in non-aggregate context");
    }

    state = PG_GETARG_POINTER(fcinfo, 0) as *mut NumericAggState;

    init_var(&raw mut tmp_var);

    pq_begintypsend(buf.as_mut_ptr());

    /* N */
    pq_sendint64(buf.as_mut_ptr(), (*state).N as uint64);

    /* sumX */
    accum_sum_final(&raw mut (*state).sumX, &raw mut tmp_var);
    numericvar_serialize(buf.as_mut_ptr(), &raw const tmp_var);

    /* sumX2 */
    accum_sum_final(&raw mut (*state).sumX2, &raw mut tmp_var);
    numericvar_serialize(buf.as_mut_ptr(), &raw const tmp_var);

    /* maxScale */
    pq_sendint32(buf.as_mut_ptr(), (*state).maxScale as uint32);

    /* maxScaleCount */
    pq_sendint64(buf.as_mut_ptr(), (*state).maxScaleCount as uint64);

    /* NaNcount */
    pq_sendint64(buf.as_mut_ptr(), (*state).NaNcount as uint64);

    /* pInfcount */
    pq_sendint64(buf.as_mut_ptr(), (*state).pInfcount as uint64);

    /* nInfcount */
    pq_sendint64(buf.as_mut_ptr(), (*state).nInfcount as uint64);

    result = pq_endtypsend(buf.as_mut_ptr());

    free_var(&raw mut tmp_var);

    PointerGetDatum(result)
}

/*
 * numeric_deserialize
 *		Deserialization function for NumericAggState for numeric aggregates that
 *		require sumX2.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_deserialize(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(numeric_deserialize);
    let sstate: *mut bytea;
    let result: *mut NumericAggState;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let mut tmp_var: NumericVar = zeroed(); /* uninitialized in the C */

    if AggCheckCallContext(fcinfo, null_mut()) == 0 {
        elog!(ERROR, "aggregate function called in non-aggregate context");
    }

    sstate = PG_GETARG_BYTEA_PP(fcinfo, 0);

    init_var(&raw mut tmp_var);

    /*
     * Initialize a StringInfo so that we can "receive" it using the standard
     * recv-function infrastructure.
     */
    initReadOnlyStringInfo(
        buf.as_mut_ptr(),
        VARDATA_ANY(sstate),
        VARSIZE_ANY_EXHDR(sstate) as c_int,
    );

    result = makeNumericAggStateCurrentContext(true);

    /* N */
    (*result).N = pq_getmsgint64(buf.as_mut_ptr());

    /* sumX */
    numericvar_deserialize(buf.as_mut_ptr(), &raw mut tmp_var);
    accum_sum_add(&raw mut (*result).sumX, &raw const tmp_var);

    /* sumX2 */
    numericvar_deserialize(buf.as_mut_ptr(), &raw mut tmp_var);
    accum_sum_add(&raw mut (*result).sumX2, &raw const tmp_var);

    /* maxScale */
    (*result).maxScale = pq_getmsgint(buf.as_mut_ptr(), 4) as c_int;

    /* maxScaleCount */
    (*result).maxScaleCount = pq_getmsgint64(buf.as_mut_ptr());

    /* NaNcount */
    (*result).NaNcount = pq_getmsgint64(buf.as_mut_ptr());

    /* pInfcount */
    (*result).pInfcount = pq_getmsgint64(buf.as_mut_ptr());

    /* nInfcount */
    (*result).nInfcount = pq_getmsgint64(buf.as_mut_ptr());

    pq_getmsgend(buf.as_mut_ptr());

    free_var(&raw mut tmp_var);

    PointerGetDatum(result)
}

/*
 * Generic inverse transition function for numeric aggregates
 * (with or without requirement for X^2).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_accum_inv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(numeric_accum_inv);
    let state: *mut NumericAggState;

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut NumericAggState
    };

    /* Should not get here with no state */
    if state.is_null() {
        elog!(ERROR, "numeric_accum_inv called with NULL state");
    }

    if !PG_ARGISNULL(fcinfo, 1) {
        /* If we fail to perform the inverse transition, return NULL */
        if !do_numeric_discard(state, PG_GETARG_NUMERIC(fcinfo, 1) as Numeric) {
            PG_RETURN_NULL!(fcinfo);
        }
    }

    PointerGetDatum(state)
}

/*
 * Integer data types in general use Numeric accumulators to share code and
 * avoid risk of overflow.  However for performance reasons optimized
 * special-purpose accumulator routines are used when possible:
 *
 * For 16-bit and 32-bit inputs, N and sum(X) fit into 64-bit, so 64-bit
 * accumulators are used for SUM and AVG of these data types.
 *
 * For 16-bit and 32-bit inputs, sum(X^2) fits into 128-bit, so 128-bit
 * accumulators are used for STDDEV_POP, STDDEV_SAMP, VAR_POP, and VAR_SAMP of
 * these data types.
 *
 * For 64-bit inputs, sum(X) fits into 128-bit, so a 128-bit accumulator is
 * used for SUM(int8) and AVG(int8).
 */

/*
 * INT128 is common/int128.h's type: the native int128 when the build has one
 * (cfg PG_INT128_TYPE), a struct of two 64-bit halves otherwise.  The C of
 * this file has no #ifdef of its own here; the choice is made in the header,
 * and its twins (pg_sys, common/int128.rs) carry both branches.
 *
 * c.h aligns the native int128 to MAXIMUM_ALIGNOF (8), and palloc
 * guarantees no more, while Rust's i128 has alignment 16.  packed(8) gives
 * the C layout exactly: the same offsets (0, 8, 16, 32), size 48 and
 * alignment 8.  The i128 fields are only read and written by value, or
 * passed by raw pointer to the int128.h twins, which access them unaligned.
 */
#[repr(C, packed(8))]
struct Int128AggState {
    calcSumX2: bool, /* if true, calculate sumX2 */
    N: int64,        /* count of processed numbers */
    sumX: INT128,    /* sum of processed numbers */
    sumX2: INT128,   /* sum of squares of processed numbers */
}

/*
 * Prepare state data for a 128-bit aggregate function that needs to compute
 * sum, count and optionally sum of squares of the input.
 */
unsafe fn makeInt128AggState(fcinfo: FunctionCallInfo, calcSumX2: bool) -> *mut Int128AggState {
    pg_func!(makeInt128AggState);
    let state: *mut Int128AggState;
    let mut agg_context: MemoryContext = null_mut(); /* set by AggCheckCallContext */
    let old_context: MemoryContext;

    if AggCheckCallContext(fcinfo, &raw mut agg_context) == 0 {
        elog!(ERROR, "aggregate function called in non-aggregate context");
    }

    old_context = MemoryContextSwitchTo(agg_context);

    state = palloc0_object::<Int128AggState>();
    (*state).calcSumX2 = calcSumX2;

    MemoryContextSwitchTo(old_context);

    state
}

/*
 * Like makeInt128AggState(), but allocate the state in the current memory
 * context.
 */
unsafe fn makeInt128AggStateCurrentContext(calcSumX2: bool) -> *mut Int128AggState {
    let state: *mut Int128AggState;

    state = palloc0_object::<Int128AggState>();
    (*state).calcSumX2 = calcSumX2;

    state
}

/*
 * Accumulate a new input value for 128-bit aggregate functions.
 */
unsafe fn do_int128_accum(state: *mut Int128AggState, newval: int64) {
    if (*state).calcSumX2 {
        int128_add_int64_mul_int64(&raw mut (*state).sumX2, newval, newval);
    }

    int128_add_int64(&raw mut (*state).sumX, newval);
    (*state).N = (*state).N.wrapping_add(1);
}

/*
 * Remove an input value from the aggregated state.
 */
unsafe fn do_int128_discard(state: *mut Int128AggState, newval: int64) {
    if (*state).calcSumX2 {
        int128_sub_int64_mul_int64(&raw mut (*state).sumX2, newval, newval);
    }

    int128_sub_int64(&raw mut (*state).sumX, newval);
    (*state).N = (*state).N.wrapping_sub(1);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2_accum(fcinfo: FunctionCallInfo) -> Datum {
    let mut state: *mut Int128AggState;

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut Int128AggState
    };

    /* Create the state data on the first call */
    if state.is_null() {
        state = makeInt128AggState(fcinfo, true);
    }

    if !PG_ARGISNULL(fcinfo, 1) {
        do_int128_accum(state, PG_GETARG_INT16(fcinfo, 1) as int64);
    }

    PointerGetDatum(state)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4_accum(fcinfo: FunctionCallInfo) -> Datum {
    let mut state: *mut Int128AggState;

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut Int128AggState
    };

    /* Create the state data on the first call */
    if state.is_null() {
        state = makeInt128AggState(fcinfo, true);
    }

    if !PG_ARGISNULL(fcinfo, 1) {
        do_int128_accum(state, PG_GETARG_INT32(fcinfo, 1) as int64);
    }

    PointerGetDatum(state)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8_accum(fcinfo: FunctionCallInfo) -> Datum {
    let mut state: *mut NumericAggState;

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut NumericAggState
    };

    /* Create the state data on the first call */
    if state.is_null() {
        state = makeNumericAggState(fcinfo, true);
    }

    if !PG_ARGISNULL(fcinfo, 1) {
        do_numeric_accum(
            state,
            int64_to_numeric(PG_GETARG_INT64(fcinfo, 1)) as Numeric,
        );
    }

    PointerGetDatum(state)
}

/*
 * Combine function for Int128AggState for aggregates which require sumX2
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_poly_combine(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(numeric_poly_combine);
    let mut state1: *mut Int128AggState;
    let state2: *mut Int128AggState;
    let mut agg_context: MemoryContext = null_mut(); /* set by AggCheckCallContext */
    let old_context: MemoryContext;

    if AggCheckCallContext(fcinfo, &raw mut agg_context) == 0 {
        elog!(ERROR, "aggregate function called in non-aggregate context");
    }

    state1 = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut Int128AggState
    };
    state2 = if PG_ARGISNULL(fcinfo, 1) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 1) as *mut Int128AggState
    };

    if state2.is_null() {
        /*
         * NULL state2 is easy, just return state1, which we know is already
         * in the agg_context
         */
        if state1.is_null() {
            PG_RETURN_NULL!(fcinfo);
        }
        return PointerGetDatum(state1);
    }

    /* manually copy all fields from state2 to state1 */
    if state1.is_null() {
        old_context = MemoryContextSwitchTo(agg_context);

        state1 = makeInt128AggState(fcinfo, true);
        (*state1).N = (*state2).N;
        (*state1).sumX = (*state2).sumX;
        (*state1).sumX2 = (*state2).sumX2;

        MemoryContextSwitchTo(old_context);

        return PointerGetDatum(state1);
    }

    if (*state2).N > 0 {
        (*state1).N = (*state1).N.wrapping_add((*state2).N);
        int128_add_int128(&raw mut (*state1).sumX, (*state2).sumX);
        int128_add_int128(&raw mut (*state1).sumX2, (*state2).sumX2);
    }
    PointerGetDatum(state1)
}

/*
 * int128_serialize - serialize a 128-bit integer to binary format
 */
#[inline]
unsafe fn int128_serialize(buf: StringInfo, val: INT128) {
    pq_sendint64(buf, PG_INT128_HI_INT64(val) as uint64);
    pq_sendint64(buf, PG_INT128_LO_UINT64(val));
}

/*
 * int128_deserialize - deserialize binary format to a 128-bit integer.
 */
#[inline]
unsafe fn int128_deserialize(buf: StringInfo) -> INT128 {
    let hi: int64 = pq_getmsgint64(buf);
    let lo: uint64 = pq_getmsgint64(buf) as uint64;

    make_int128(hi, lo)
}

/*
 * numeric_poly_serialize
 *		Serialize Int128AggState into bytea for aggregate functions which
 *		require sumX2.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_poly_serialize(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(numeric_poly_serialize);
    let state: *mut Int128AggState;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let result: *mut bytea;

    /* Ensure we disallow calling when not in aggregate context */
    if AggCheckCallContext(fcinfo, null_mut()) == 0 {
        elog!(ERROR, "aggregate function called in non-aggregate context");
    }

    state = PG_GETARG_POINTER(fcinfo, 0) as *mut Int128AggState;

    pq_begintypsend(buf.as_mut_ptr());

    /* N */
    pq_sendint64(buf.as_mut_ptr(), (*state).N as uint64);

    /* sumX */
    int128_serialize(buf.as_mut_ptr(), (*state).sumX);

    /* sumX2 */
    int128_serialize(buf.as_mut_ptr(), (*state).sumX2);

    result = pq_endtypsend(buf.as_mut_ptr());

    PointerGetDatum(result)
}

/*
 * numeric_poly_deserialize
 *		Deserialize Int128AggState from bytea for aggregate functions which
 *		require sumX2.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_poly_deserialize(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(numeric_poly_deserialize);
    let sstate: *mut bytea;
    let result: *mut Int128AggState;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    if AggCheckCallContext(fcinfo, null_mut()) == 0 {
        elog!(ERROR, "aggregate function called in non-aggregate context");
    }

    sstate = PG_GETARG_BYTEA_PP(fcinfo, 0);

    /*
     * Initialize a StringInfo so that we can "receive" it using the standard
     * recv-function infrastructure.
     */
    initReadOnlyStringInfo(
        buf.as_mut_ptr(),
        VARDATA_ANY(sstate),
        VARSIZE_ANY_EXHDR(sstate) as c_int,
    );

    result = makeInt128AggStateCurrentContext(true);

    /* N */
    (*result).N = pq_getmsgint64(buf.as_mut_ptr());

    /* sumX */
    (*result).sumX = int128_deserialize(buf.as_mut_ptr());

    /* sumX2 */
    (*result).sumX2 = int128_deserialize(buf.as_mut_ptr());

    pq_getmsgend(buf.as_mut_ptr());

    PointerGetDatum(result)
}

/*
 * Transition function for int8 input when we don't need sumX2.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8_avg_accum(fcinfo: FunctionCallInfo) -> Datum {
    let mut state: *mut Int128AggState;

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut Int128AggState
    };

    /* Create the state data on the first call */
    if state.is_null() {
        state = makeInt128AggState(fcinfo, false);
    }

    if !PG_ARGISNULL(fcinfo, 1) {
        do_int128_accum(state, PG_GETARG_INT64(fcinfo, 1));
    }

    PointerGetDatum(state)
}

/*
 * Combine function for Int128AggState for aggregates which don't require
 * sumX2
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8_avg_combine(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int8_avg_combine);
    let mut state1: *mut Int128AggState;
    let state2: *mut Int128AggState;
    let mut agg_context: MemoryContext = null_mut(); /* set by AggCheckCallContext */
    let old_context: MemoryContext;

    if AggCheckCallContext(fcinfo, &raw mut agg_context) == 0 {
        elog!(ERROR, "aggregate function called in non-aggregate context");
    }

    state1 = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut Int128AggState
    };
    state2 = if PG_ARGISNULL(fcinfo, 1) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 1) as *mut Int128AggState
    };

    if state2.is_null() {
        /*
         * NULL state2 is easy, just return state1, which we know is already
         * in the agg_context
         */
        if state1.is_null() {
            PG_RETURN_NULL!(fcinfo);
        }
        return PointerGetDatum(state1);
    }

    /* manually copy all fields from state2 to state1 */
    if state1.is_null() {
        old_context = MemoryContextSwitchTo(agg_context);

        state1 = makeInt128AggState(fcinfo, false);
        (*state1).N = (*state2).N;
        (*state1).sumX = (*state2).sumX;

        MemoryContextSwitchTo(old_context);

        return PointerGetDatum(state1);
    }

    if (*state2).N > 0 {
        (*state1).N = (*state1).N.wrapping_add((*state2).N);
        int128_add_int128(&raw mut (*state1).sumX, (*state2).sumX);
    }
    PointerGetDatum(state1)
}

/*
 * int8_avg_serialize
 *		Serialize Int128AggState into bytea for aggregate functions which
 *		don't require sumX2.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8_avg_serialize(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int8_avg_serialize);
    let state: *mut Int128AggState;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let result: *mut bytea;

    /* Ensure we disallow calling when not in aggregate context */
    if AggCheckCallContext(fcinfo, null_mut()) == 0 {
        elog!(ERROR, "aggregate function called in non-aggregate context");
    }

    state = PG_GETARG_POINTER(fcinfo, 0) as *mut Int128AggState;

    pq_begintypsend(buf.as_mut_ptr());

    /* N */
    pq_sendint64(buf.as_mut_ptr(), (*state).N as uint64);

    /* sumX */
    int128_serialize(buf.as_mut_ptr(), (*state).sumX);

    result = pq_endtypsend(buf.as_mut_ptr());

    PointerGetDatum(result)
}

/*
 * int8_avg_deserialize
 *		Deserialize Int128AggState from bytea for aggregate functions which
 *		don't require sumX2.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8_avg_deserialize(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int8_avg_deserialize);
    let sstate: *mut bytea;
    let result: *mut Int128AggState;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    if AggCheckCallContext(fcinfo, null_mut()) == 0 {
        elog!(ERROR, "aggregate function called in non-aggregate context");
    }

    sstate = PG_GETARG_BYTEA_PP(fcinfo, 0);

    /*
     * Initialize a StringInfo so that we can "receive" it using the standard
     * recv-function infrastructure.
     */
    initReadOnlyStringInfo(
        buf.as_mut_ptr(),
        VARDATA_ANY(sstate),
        VARSIZE_ANY_EXHDR(sstate) as c_int,
    );

    result = makeInt128AggStateCurrentContext(false);

    /* N */
    (*result).N = pq_getmsgint64(buf.as_mut_ptr());

    /* sumX */
    (*result).sumX = int128_deserialize(buf.as_mut_ptr());

    pq_getmsgend(buf.as_mut_ptr());

    PointerGetDatum(result)
}

/*
 * Inverse transition functions to go with the above.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2_accum_inv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int2_accum_inv);
    let state: *mut Int128AggState;

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut Int128AggState
    };

    /* Should not get here with no state */
    if state.is_null() {
        elog!(ERROR, "int2_accum_inv called with NULL state");
    }

    if !PG_ARGISNULL(fcinfo, 1) {
        do_int128_discard(state, PG_GETARG_INT16(fcinfo, 1) as int64);
    }

    PointerGetDatum(state)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4_accum_inv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int4_accum_inv);
    let state: *mut Int128AggState;

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut Int128AggState
    };

    /* Should not get here with no state */
    if state.is_null() {
        elog!(ERROR, "int4_accum_inv called with NULL state");
    }

    if !PG_ARGISNULL(fcinfo, 1) {
        do_int128_discard(state, PG_GETARG_INT32(fcinfo, 1) as int64);
    }

    PointerGetDatum(state)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8_accum_inv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int8_accum_inv);
    let state: *mut NumericAggState;

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut NumericAggState
    };

    /* Should not get here with no state */
    if state.is_null() {
        elog!(ERROR, "int8_accum_inv called with NULL state");
    }

    if !PG_ARGISNULL(fcinfo, 1) {
        /* Should never fail, all inputs have dscale 0 */
        if !do_numeric_discard(
            state,
            int64_to_numeric(PG_GETARG_INT64(fcinfo, 1)) as Numeric,
        ) {
            elog!(ERROR, "do_numeric_discard failed unexpectedly");
        }
    }

    PointerGetDatum(state)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8_avg_accum_inv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int8_avg_accum_inv);
    let state: *mut Int128AggState;

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut Int128AggState
    };

    /* Should not get here with no state */
    if state.is_null() {
        elog!(ERROR, "int8_avg_accum_inv called with NULL state");
    }

    if !PG_ARGISNULL(fcinfo, 1) {
        do_int128_discard(state, PG_GETARG_INT64(fcinfo, 1));
    }

    PointerGetDatum(state)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_poly_sum(fcinfo: FunctionCallInfo) -> Datum {
    let state: *mut Int128AggState;
    let res: Numeric;
    let mut result: NumericVar = zeroed(); /* uninitialized in the C */

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut Int128AggState
    };

    /* If there were no non-null inputs, return NULL */
    if state.is_null() || (*state).N == 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    init_var(&raw mut result);

    int128_to_numericvar((*state).sumX, &raw mut result);

    res = make_result(&raw const result);

    free_var(&raw mut result);

    NumericGetDatum(res as pg_sys::Numeric)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_poly_avg(fcinfo: FunctionCallInfo) -> Datum {
    let state: *mut Int128AggState;
    let mut result: NumericVar = zeroed(); /* uninitialized in the C */
    let countd: Datum;
    let sumd: Datum;

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut Int128AggState
    };

    /* If there were no non-null inputs, return NULL */
    if state.is_null() || (*state).N == 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    init_var(&raw mut result);

    int128_to_numericvar((*state).sumX, &raw mut result);

    countd = NumericGetDatum(int64_to_numeric((*state).N));
    sumd = NumericGetDatum(make_result(&raw const result) as pg_sys::Numeric);

    free_var(&raw mut result);

    DirectFunctionCall2(numeric_div, sumd, countd)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_avg(fcinfo: FunctionCallInfo) -> Datum {
    let state: *mut NumericAggState;
    let N_datum: Datum;
    let sumX_datum: Datum;
    let mut sumX_var: NumericVar = zeroed(); /* uninitialized in the C */

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut NumericAggState
    };

    /* If there were no non-null inputs, return NULL */
    if state.is_null() || NA_TOTAL_COUNT(state) == 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    if (*state).NaNcount > 0 {
        /* there was at least one NaN input */
        return NumericGetDatum(make_result(&raw const const_nan) as pg_sys::Numeric);
    }

    /* adding plus and minus infinities gives NaN */
    if (*state).pInfcount > 0 && (*state).nInfcount > 0 {
        return NumericGetDatum(make_result(&raw const const_nan) as pg_sys::Numeric);
    }
    if (*state).pInfcount > 0 {
        return NumericGetDatum(make_result(&raw const const_pinf) as pg_sys::Numeric);
    }
    if (*state).nInfcount > 0 {
        return NumericGetDatum(make_result(&raw const const_ninf) as pg_sys::Numeric);
    }

    N_datum = NumericGetDatum(int64_to_numeric((*state).N));

    init_var(&raw mut sumX_var);
    accum_sum_final(&raw mut (*state).sumX, &raw mut sumX_var);
    sumX_datum = NumericGetDatum(make_result(&raw const sumX_var) as pg_sys::Numeric);
    free_var(&raw mut sumX_var);

    DirectFunctionCall2(numeric_div, sumX_datum, N_datum)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_sum(fcinfo: FunctionCallInfo) -> Datum {
    let state: *mut NumericAggState;
    let mut sumX_var: NumericVar = zeroed(); /* uninitialized in the C */
    let result: Numeric;

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut NumericAggState
    };

    /* If there were no non-null inputs, return NULL */
    if state.is_null() || NA_TOTAL_COUNT(state) == 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    if (*state).NaNcount > 0 {
        /* there was at least one NaN input */
        return NumericGetDatum(make_result(&raw const const_nan) as pg_sys::Numeric);
    }

    /* adding plus and minus infinities gives NaN */
    if (*state).pInfcount > 0 && (*state).nInfcount > 0 {
        return NumericGetDatum(make_result(&raw const const_nan) as pg_sys::Numeric);
    }
    if (*state).pInfcount > 0 {
        return NumericGetDatum(make_result(&raw const const_pinf) as pg_sys::Numeric);
    }
    if (*state).nInfcount > 0 {
        return NumericGetDatum(make_result(&raw const const_ninf) as pg_sys::Numeric);
    }

    init_var(&raw mut sumX_var);
    accum_sum_final(&raw mut (*state).sumX, &raw mut sumX_var);
    result = make_result(&raw const sumX_var);
    free_var(&raw mut sumX_var);

    NumericGetDatum(result as pg_sys::Numeric)
}

/*
 * Workhorse routine for the standard deviance and variance
 * aggregates. 'state' is aggregate's transition state.
 * 'variance' specifies whether we should calculate the
 * variance or the standard deviation. 'sample' indicates whether the
 * caller is interested in the sample or the population
 * variance/stddev.
 *
 * If appropriate variance statistic is undefined for the input,
 * *is_null is set to true and NULL is returned.
 */
unsafe fn numeric_stddev_internal(
    state: *mut NumericAggState,
    variance: bool,
    sample: bool,
    is_null: *mut bool,
) -> Numeric {
    let res: Numeric;
    let mut vN: NumericVar = zeroed(); /* uninitialized in the C */
    let mut vsumX: NumericVar = zeroed(); /* uninitialized in the C */
    let mut vsumX2: NumericVar = zeroed(); /* uninitialized in the C */
    let mut vNminus1: NumericVar = zeroed(); /* uninitialized in the C */
    let totCount: int64;
    let mut rscale: c_int;

    /*
     * Sample stddev and variance are undefined when N <= 1; population stddev
     * is undefined when N == 0.  Return NULL in either case (note that NaNs
     * and infinities count as normal inputs for this purpose).
     */
    if state.is_null() || {
        totCount = NA_TOTAL_COUNT(state);
        totCount == 0
    } {
        *is_null = true;
        return null_mut();
    }

    if sample && totCount <= 1 {
        *is_null = true;
        return null_mut();
    }

    *is_null = false;

    /*
     * Deal with NaN and infinity cases.  By analogy to the behavior of the
     * float8 functions, any infinity input produces NaN output.
     */
    if (*state).NaNcount > 0 || (*state).pInfcount > 0 || (*state).nInfcount > 0 {
        return make_result(&raw const const_nan);
    }

    /* OK, normal calculation applies */
    init_var(&raw mut vN);
    init_var(&raw mut vsumX);
    init_var(&raw mut vsumX2);

    int64_to_numericvar((*state).N, &raw mut vN);
    accum_sum_final(&raw mut (*state).sumX, &raw mut vsumX);
    accum_sum_final(&raw mut (*state).sumX2, &raw mut vsumX2);

    init_var(&raw mut vNminus1);
    sub_var(&raw const vN, &raw const const_one, &raw mut vNminus1);

    /* compute rscale for mul_var calls */
    rscale = vsumX.dscale.wrapping_mul(2);

    mul_var(&raw const vsumX, &raw const vsumX, &raw mut vsumX, rscale); /* vsumX = sumX * sumX */
    mul_var(&raw const vN, &raw const vsumX2, &raw mut vsumX2, rscale); /* vsumX2 = N * sumX2 */
    sub_var(&raw const vsumX2, &raw const vsumX, &raw mut vsumX2); /* N * sumX2 - sumX * sumX */

    if cmp_var(&raw const vsumX2, &raw const const_zero) <= 0 {
        /* Watch out for roundoff error producing a negative numerator */
        res = make_result(&raw const const_zero);
    } else {
        if sample {
            mul_var(&raw const vN, &raw const vNminus1, &raw mut vNminus1, 0); /* N * (N - 1) */
        } else {
            mul_var(&raw const vN, &raw const vN, &raw mut vNminus1, 0); /* N * N */
        }
        rscale = select_div_scale(&raw const vsumX2, &raw const vNminus1);
        div_var(
            &raw const vsumX2,
            &raw const vNminus1,
            &raw mut vsumX,
            rscale,
            true,
            true,
        ); /* variance */
        if !variance {
            sqrt_var(&raw const vsumX, &raw mut vsumX, rscale); /* stddev */
        }

        res = make_result(&raw const vsumX);
    }

    free_var(&raw mut vNminus1);
    free_var(&raw mut vsumX);
    free_var(&raw mut vsumX2);

    res
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_var_samp(fcinfo: FunctionCallInfo) -> Datum {
    let state: *mut NumericAggState;
    let res: Numeric;
    let mut is_null: bool = false; /* uninitialized in the C; set by numeric_stddev_internal */

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut NumericAggState
    };

    res = numeric_stddev_internal(state, true, true, &raw mut is_null);

    if is_null {
        PG_RETURN_NULL!(fcinfo);
    } else {
        NumericGetDatum(res as pg_sys::Numeric)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_stddev_samp(fcinfo: FunctionCallInfo) -> Datum {
    let state: *mut NumericAggState;
    let res: Numeric;
    let mut is_null: bool = false; /* uninitialized in the C; set by numeric_stddev_internal */

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut NumericAggState
    };

    res = numeric_stddev_internal(state, false, true, &raw mut is_null);

    if is_null {
        PG_RETURN_NULL!(fcinfo);
    } else {
        NumericGetDatum(res as pg_sys::Numeric)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_var_pop(fcinfo: FunctionCallInfo) -> Datum {
    let state: *mut NumericAggState;
    let res: Numeric;
    let mut is_null: bool = false; /* uninitialized in the C; set by numeric_stddev_internal */

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut NumericAggState
    };

    res = numeric_stddev_internal(state, true, false, &raw mut is_null);

    if is_null {
        PG_RETURN_NULL!(fcinfo);
    } else {
        NumericGetDatum(res as pg_sys::Numeric)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_stddev_pop(fcinfo: FunctionCallInfo) -> Datum {
    let state: *mut NumericAggState;
    let res: Numeric;
    let mut is_null: bool = false; /* uninitialized in the C; set by numeric_stddev_internal */

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut NumericAggState
    };

    res = numeric_stddev_internal(state, false, false, &raw mut is_null);

    if is_null {
        PG_RETURN_NULL!(fcinfo);
    } else {
        NumericGetDatum(res as pg_sys::Numeric)
    }
}

unsafe fn numeric_poly_stddev_internal(
    state: *mut Int128AggState,
    variance: bool,
    sample: bool,
    is_null: *mut bool,
) -> Numeric {
    let mut numstate: NumericAggState = zeroed(); /* uninitialized in the C; memset below */
    let res: Numeric;

    /* Initialize an empty agg state */
    memset(
        &raw mut numstate as *mut c_void,
        0,
        size_of::<NumericAggState>(),
    );

    if !state.is_null() {
        let mut tmp_var: NumericVar = zeroed(); /* uninitialized in the C */

        numstate.N = (*state).N;

        init_var(&raw mut tmp_var);

        int128_to_numericvar((*state).sumX, &raw mut tmp_var);
        accum_sum_add(&raw mut numstate.sumX, &raw const tmp_var);

        int128_to_numericvar((*state).sumX2, &raw mut tmp_var);
        accum_sum_add(&raw mut numstate.sumX2, &raw const tmp_var);

        free_var(&raw mut tmp_var);
    }

    res = numeric_stddev_internal(&raw mut numstate, variance, sample, is_null);

    if numstate.sumX.ndigits > 0 {
        pfree(numstate.sumX.pos_digits as *mut c_void);
        pfree(numstate.sumX.neg_digits as *mut c_void);
    }
    if numstate.sumX2.ndigits > 0 {
        pfree(numstate.sumX2.pos_digits as *mut c_void);
        pfree(numstate.sumX2.neg_digits as *mut c_void);
    }

    res
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_poly_var_samp(fcinfo: FunctionCallInfo) -> Datum {
    let state: *mut Int128AggState;
    let res: Numeric;
    let mut is_null: bool = false; /* uninitialized in the C; set by numeric_poly_stddev_internal */

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut Int128AggState
    };

    res = numeric_poly_stddev_internal(state, true, true, &raw mut is_null);

    if is_null {
        PG_RETURN_NULL!(fcinfo);
    } else {
        NumericGetDatum(res as pg_sys::Numeric)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_poly_stddev_samp(fcinfo: FunctionCallInfo) -> Datum {
    let state: *mut Int128AggState;
    let res: Numeric;
    let mut is_null: bool = false; /* uninitialized in the C; set by numeric_poly_stddev_internal */

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut Int128AggState
    };

    res = numeric_poly_stddev_internal(state, false, true, &raw mut is_null);

    if is_null {
        PG_RETURN_NULL!(fcinfo);
    } else {
        NumericGetDatum(res as pg_sys::Numeric)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_poly_var_pop(fcinfo: FunctionCallInfo) -> Datum {
    let state: *mut Int128AggState;
    let res: Numeric;
    let mut is_null: bool = false; /* uninitialized in the C; set by numeric_poly_stddev_internal */

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut Int128AggState
    };

    res = numeric_poly_stddev_internal(state, true, false, &raw mut is_null);

    if is_null {
        PG_RETURN_NULL!(fcinfo);
    } else {
        NumericGetDatum(res as pg_sys::Numeric)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_poly_stddev_pop(fcinfo: FunctionCallInfo) -> Datum {
    let state: *mut Int128AggState;
    let res: Numeric;
    let mut is_null: bool = false; /* uninitialized in the C; set by numeric_poly_stddev_internal */

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut Int128AggState
    };

    res = numeric_poly_stddev_internal(state, false, false, &raw mut is_null);

    if is_null {
        PG_RETURN_NULL!(fcinfo);
    } else {
        NumericGetDatum(res as pg_sys::Numeric)
    }
}

/*
 * SUM transition functions for integer datatypes.
 *
 * To avoid overflow, we use accumulators wider than the input datatype.
 * A Numeric accumulator is needed for int8 input; for int4 and int2
 * inputs, we use int8 accumulators which should be sufficient for practical
 * purposes.  (The latter two therefore don't really belong in this file,
 * but we keep them here anyway.)
 *
 * Because SQL defines the SUM() of no values to be NULL, not zero,
 * the initial condition of the transition data value needs to be NULL. This
 * means we can't rely on ExecAgg to automatically insert the first non-null
 * data value into the transition data: it doesn't know how to do the type
 * conversion.  The upshot is that these routines have to be marked non-strict
 * and handle substitution of the first non-null input themselves.
 *
 * Note: these functions are used only in plain aggregation mode.
 * In moving-aggregate mode, we use intX_avg_accum and intX_avg_accum_inv.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2_sum(fcinfo: FunctionCallInfo) -> Datum {
    let oldsum: int64;
    let newval: int64;

    if PG_ARGISNULL(fcinfo, 0) {
        /* No non-null input seen so far... */
        if PG_ARGISNULL(fcinfo, 1) {
            PG_RETURN_NULL!(fcinfo); /* still no non-null */
        }
        /* This is the first non-null input. */
        newval = PG_GETARG_INT16(fcinfo, 1) as int64;
        return Int64GetDatum(newval);
    }

    oldsum = PG_GETARG_INT64(fcinfo, 0);

    /* Leave sum unchanged if new input is null. */
    if PG_ARGISNULL(fcinfo, 1) {
        return Int64GetDatum(oldsum);
    }

    /* OK to do the addition. */
    newval = oldsum.wrapping_add(PG_GETARG_INT16(fcinfo, 1) as int64);

    Int64GetDatum(newval)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4_sum(fcinfo: FunctionCallInfo) -> Datum {
    let oldsum: int64;
    let newval: int64;

    if PG_ARGISNULL(fcinfo, 0) {
        /* No non-null input seen so far... */
        if PG_ARGISNULL(fcinfo, 1) {
            PG_RETURN_NULL!(fcinfo); /* still no non-null */
        }
        /* This is the first non-null input. */
        newval = PG_GETARG_INT32(fcinfo, 1) as int64;
        return Int64GetDatum(newval);
    }

    oldsum = PG_GETARG_INT64(fcinfo, 0);

    /* Leave sum unchanged if new input is null. */
    if PG_ARGISNULL(fcinfo, 1) {
        return Int64GetDatum(oldsum);
    }

    /* OK to do the addition. */
    newval = oldsum.wrapping_add(PG_GETARG_INT32(fcinfo, 1) as int64);

    Int64GetDatum(newval)
}

/*
 * Note: this function is obsolete, it's no longer used for SUM(int8).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8_sum(fcinfo: FunctionCallInfo) -> Datum {
    let oldsum: Numeric;

    if PG_ARGISNULL(fcinfo, 0) {
        /* No non-null input seen so far... */
        if PG_ARGISNULL(fcinfo, 1) {
            PG_RETURN_NULL!(fcinfo); /* still no non-null */
        }
        /* This is the first non-null input. */
        return NumericGetDatum(int64_to_numeric(PG_GETARG_INT64(fcinfo, 1)));
    }

    /*
     * Note that we cannot special-case the aggregate case here, as we do for
     * int2_sum and int4_sum: numeric is of variable size, so we cannot modify
     * our first parameter in-place.
     */

    oldsum = PG_GETARG_NUMERIC(fcinfo, 0) as Numeric;

    /* Leave sum unchanged if new input is null. */
    if PG_ARGISNULL(fcinfo, 1) {
        return NumericGetDatum(oldsum as pg_sys::Numeric);
    }

    /* OK to do the addition. */
    DirectFunctionCall2(
        numeric_add,
        NumericGetDatum(oldsum as pg_sys::Numeric),
        NumericGetDatum(int64_to_numeric(PG_GETARG_INT64(fcinfo, 1))),
    )
}

/*
 * Routines for avg(int2) and avg(int4).  The transition datatype
 * is a two-element int8 array, holding count and sum.
 *
 * These functions are also used for sum(int2) and sum(int4) when
 * operating in moving-aggregate mode, since for correct inverse transitions
 * we need to count the inputs.
 */

#[repr(C)]
struct Int8TransTypeData {
    count: int64,
    sum: int64,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2_avg_accum(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int2_avg_accum);
    let transarray: *mut ArrayType;
    let newval: int16 = PG_GETARG_INT16(fcinfo, 1);
    let transdata: *mut Int8TransTypeData;

    /*
     * If we're invoked as an aggregate, we can cheat and modify our first
     * parameter in-place to reduce palloc overhead. Otherwise we need to make
     * a copy of it before scribbling on it.
     */
    if AggCheckCallContext(fcinfo, null_mut()) != 0 {
        transarray = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    } else {
        transarray = PG_GETARG_ARRAYTYPE_P_COPY(fcinfo, 0);
    }

    if ARR_HASNULL(transarray)
        || ARR_SIZE(transarray) != ARR_OVERHEAD_NONULLS(1) + size_of::<Int8TransTypeData>()
    {
        elog!(ERROR, "expected 2-element int8 array");
    }

    transdata = ARR_DATA_PTR(transarray) as *mut Int8TransTypeData;
    (*transdata).count = (*transdata).count.wrapping_add(1);
    (*transdata).sum = (*transdata).sum.wrapping_add(newval as int64);

    PointerGetDatum(transarray)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4_avg_accum(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int4_avg_accum);
    let transarray: *mut ArrayType;
    let newval: int32 = PG_GETARG_INT32(fcinfo, 1);
    let transdata: *mut Int8TransTypeData;

    /*
     * If we're invoked as an aggregate, we can cheat and modify our first
     * parameter in-place to reduce palloc overhead. Otherwise we need to make
     * a copy of it before scribbling on it.
     */
    if AggCheckCallContext(fcinfo, null_mut()) != 0 {
        transarray = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    } else {
        transarray = PG_GETARG_ARRAYTYPE_P_COPY(fcinfo, 0);
    }

    if ARR_HASNULL(transarray)
        || ARR_SIZE(transarray) != ARR_OVERHEAD_NONULLS(1) + size_of::<Int8TransTypeData>()
    {
        elog!(ERROR, "expected 2-element int8 array");
    }

    transdata = ARR_DATA_PTR(transarray) as *mut Int8TransTypeData;
    (*transdata).count = (*transdata).count.wrapping_add(1);
    (*transdata).sum = (*transdata).sum.wrapping_add(newval as int64);

    PointerGetDatum(transarray)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4_avg_combine(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int4_avg_combine);
    let transarray1: *mut ArrayType;
    let transarray2: *mut ArrayType;
    let state1: *mut Int8TransTypeData;
    let state2: *mut Int8TransTypeData;

    if AggCheckCallContext(fcinfo, null_mut()) == 0 {
        elog!(ERROR, "aggregate function called in non-aggregate context");
    }

    transarray1 = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    transarray2 = PG_GETARG_ARRAYTYPE_P(fcinfo, 1);

    if ARR_HASNULL(transarray1)
        || ARR_SIZE(transarray1) != ARR_OVERHEAD_NONULLS(1) + size_of::<Int8TransTypeData>()
    {
        elog!(ERROR, "expected 2-element int8 array");
    }

    if ARR_HASNULL(transarray2)
        || ARR_SIZE(transarray2) != ARR_OVERHEAD_NONULLS(1) + size_of::<Int8TransTypeData>()
    {
        elog!(ERROR, "expected 2-element int8 array");
    }

    state1 = ARR_DATA_PTR(transarray1) as *mut Int8TransTypeData;
    state2 = ARR_DATA_PTR(transarray2) as *mut Int8TransTypeData;

    (*state1).count = (*state1).count.wrapping_add((*state2).count);
    (*state1).sum = (*state1).sum.wrapping_add((*state2).sum);

    PointerGetDatum(transarray1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2_avg_accum_inv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int2_avg_accum_inv);
    let transarray: *mut ArrayType;
    let newval: int16 = PG_GETARG_INT16(fcinfo, 1);
    let transdata: *mut Int8TransTypeData;

    /*
     * If we're invoked as an aggregate, we can cheat and modify our first
     * parameter in-place to reduce palloc overhead. Otherwise we need to make
     * a copy of it before scribbling on it.
     */
    if AggCheckCallContext(fcinfo, null_mut()) != 0 {
        transarray = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    } else {
        transarray = PG_GETARG_ARRAYTYPE_P_COPY(fcinfo, 0);
    }

    if ARR_HASNULL(transarray)
        || ARR_SIZE(transarray) != ARR_OVERHEAD_NONULLS(1) + size_of::<Int8TransTypeData>()
    {
        elog!(ERROR, "expected 2-element int8 array");
    }

    transdata = ARR_DATA_PTR(transarray) as *mut Int8TransTypeData;
    (*transdata).count = (*transdata).count.wrapping_sub(1);
    (*transdata).sum = (*transdata).sum.wrapping_sub(newval as int64);

    PointerGetDatum(transarray)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4_avg_accum_inv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int4_avg_accum_inv);
    let transarray: *mut ArrayType;
    let newval: int32 = PG_GETARG_INT32(fcinfo, 1);
    let transdata: *mut Int8TransTypeData;

    /*
     * If we're invoked as an aggregate, we can cheat and modify our first
     * parameter in-place to reduce palloc overhead. Otherwise we need to make
     * a copy of it before scribbling on it.
     */
    if AggCheckCallContext(fcinfo, null_mut()) != 0 {
        transarray = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    } else {
        transarray = PG_GETARG_ARRAYTYPE_P_COPY(fcinfo, 0);
    }

    if ARR_HASNULL(transarray)
        || ARR_SIZE(transarray) != ARR_OVERHEAD_NONULLS(1) + size_of::<Int8TransTypeData>()
    {
        elog!(ERROR, "expected 2-element int8 array");
    }

    transdata = ARR_DATA_PTR(transarray) as *mut Int8TransTypeData;
    (*transdata).count = (*transdata).count.wrapping_sub(1);
    (*transdata).sum = (*transdata).sum.wrapping_sub(newval as int64);

    PointerGetDatum(transarray)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8_avg(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int8_avg);
    let transarray: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let transdata: *mut Int8TransTypeData;
    let countd: Datum;
    let sumd: Datum;

    if ARR_HASNULL(transarray)
        || ARR_SIZE(transarray) != ARR_OVERHEAD_NONULLS(1) + size_of::<Int8TransTypeData>()
    {
        elog!(ERROR, "expected 2-element int8 array");
    }
    transdata = ARR_DATA_PTR(transarray) as *mut Int8TransTypeData;

    /* SQL defines AVG of no values to be NULL */
    if (*transdata).count == 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    countd = NumericGetDatum(int64_to_numeric((*transdata).count));
    sumd = NumericGetDatum(int64_to_numeric((*transdata).sum));

    DirectFunctionCall2(numeric_div, sumd, countd)
}

/*
 * SUM(int2) and SUM(int4) both return int8, so we can use this
 * final function for both.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2int4_sum(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int2int4_sum);
    let transarray: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let transdata: *mut Int8TransTypeData;

    if ARR_HASNULL(transarray)
        || ARR_SIZE(transarray) != ARR_OVERHEAD_NONULLS(1) + size_of::<Int8TransTypeData>()
    {
        elog!(ERROR, "expected 2-element int8 array");
    }
    transdata = ARR_DATA_PTR(transarray) as *mut Int8TransTypeData;

    /* SQL defines SUM of no values to be NULL */
    if (*transdata).count == 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    Int64GetDatumFast((*transdata).sum)
}

/* ----------------------------------------------------------------------
 *
 * Debug support
 *
 * ----------------------------------------------------------------------
 */

/* #ifdef NUMERIC_DEBUG */

/*
 * dump_numeric() - Dump a value in the db storage format for debugging
 */
#[cfg(NUMERIC_DEBUG)]
unsafe fn dump_numeric(str: *const c_char, num: Numeric) {
    let digits: *mut NumericDigit = NUMERIC_DIGITS(num);
    let ndigits: c_int;
    let mut i: c_int;

    /* the size_t is converted to int */
    ndigits = NUMERIC_NDIGITS(num) as c_int;

    printf!(
        "%s: NUMERIC w=%d d=%d ",
        str,
        NUMERIC_WEIGHT(num),
        NUMERIC_DSCALE(num)
    );
    match NUMERIC_SIGN(num) {
        NUMERIC_POS => {
            printf!("POS");
        }
        NUMERIC_NEG => {
            printf!("NEG");
        }
        NUMERIC_NAN => {
            printf!("NaN");
        }
        NUMERIC_PINF => {
            printf!("Infinity");
        }
        NUMERIC_NINF => {
            printf!("-Infinity");
        }
        _ => {
            /* the int is passed for %x */
            printf!("SIGN=0x%x", NUMERIC_SIGN(num) as c_uint);
        }
    }

    i = 0;
    while i < ndigits {
        /* the digit is promoted to int */
        printf!(" %0*d", DEC_DIGITS, *digits.offset(i as isize) as c_int);
        i += 1;
    }
    printf!("\n");
}

/*
 * dump_var() - Dump a value in the variable format for debugging
 */
#[cfg(NUMERIC_DEBUG)]
#[allow(dead_code)] /* the C never calls dump_var() */
unsafe fn dump_var(str: *const c_char, var: *mut NumericVar) {
    let mut i: c_int;

    printf!("%s: VAR w=%d d=%d ", str, (*var).weight, (*var).dscale);
    match (*var).sign {
        NUMERIC_POS => {
            printf!("POS");
        }
        NUMERIC_NEG => {
            printf!("NEG");
        }
        NUMERIC_NAN => {
            printf!("NaN");
        }
        NUMERIC_PINF => {
            printf!("Infinity");
        }
        NUMERIC_NINF => {
            printf!("-Infinity");
        }
        _ => {
            /* the int is passed for %x */
            printf!("SIGN=0x%x", (*var).sign as c_uint);
        }
    }

    i = 0;
    while i < (*var).ndigits {
        /* the digit is promoted to int */
        printf!(
            " %0*d",
            DEC_DIGITS,
            *(*var).digits.offset(i as isize) as c_int
        );
        i += 1;
    }

    printf!("\n");
}
/* #endif							/* NUMERIC_DEBUG */ */

/* ----------------------------------------------------------------------
 *
 * Local functions follow
 *
 * In general, these do not support "special" (NaN or infinity) inputs;
 * callers should handle those possibilities first.
 * (There are one or two exceptions, noted in their header comments.)
 *
 * ----------------------------------------------------------------------
 */

/*
 * alloc_var() -
 *
 *	Allocate a digit buffer of ndigits digits (plus a spare digit for rounding)
 */
unsafe fn alloc_var(var: *mut NumericVar, ndigits: c_int) {
    digitbuf_free((*var).buf);
    (*var).buf = digitbuf_alloc(ndigits.wrapping_add(1));
    *(*var).buf.add(0) = 0; /* spare digit for rounding */
    (*var).digits = (*var).buf.add(1);
    (*var).ndigits = ndigits;
}

/*
 * free_var() -
 *
 *	Return the digit buffer of a variable to the free pool
 */
unsafe fn free_var(var: *mut NumericVar) {
    digitbuf_free((*var).buf);
    (*var).buf = null_mut();
    (*var).digits = null_mut();
    (*var).sign = NUMERIC_NAN;
}

/*
 * zero_var() -
 *
 *	Set a variable to ZERO.
 *	Note: its dscale is not touched.
 */
unsafe fn zero_var(var: *mut NumericVar) {
    digitbuf_free((*var).buf);
    (*var).buf = null_mut();
    (*var).digits = null_mut();
    (*var).ndigits = 0;
    (*var).weight = 0; /* by convention; doesn't really matter */
    (*var).sign = NUMERIC_POS; /* anything but NAN... */
}

/*
 * set_var_from_str()
 *
 *	Parse a string and put the number into a variable
 *
 * This function does not handle leading or trailing spaces.  It returns
 * the end+1 position parsed into *endptr, so that caller can check for
 * trailing spaces/garbage if deemed necessary.
 *
 * cp is the place to actually start parsing; str is what to use in error
 * reports.  (Typically cp would be the same except advanced over spaces.)
 *
 * Returns true on success, false on failure (if escontext points to an
 * ErrorSaveContext; otherwise errors are thrown).
 */
/* PERF: size of set_var_from_str()'s stack buffer for decimal digits */
const DECDIGITS_LOCAL: usize = 128;

unsafe fn set_var_from_str(
    str: *const c_char,
    mut cp: *const c_char,
    dest: *mut NumericVar,
    endptr: *mut *const c_char,
    escontext: *mut Node,
) -> bool {
    pg_func!(set_var_from_str);
    let mut have_dp: bool = false;
    let mut i: c_int;
    let decdigits: *mut c_uchar;
    let mut sign: c_int = NUMERIC_POS;
    let mut dweight: c_int = -1;
    let ddigits: c_int;
    let mut dscale: c_int = 0;
    let weight: c_int;
    let mut ndigits: c_int;
    let offset: c_int;
    let mut digits: *mut NumericDigit;

    /* each "goto invalid_syntax" is a "break 'invalid_syntax" */
    'invalid_syntax: {
        /* each "goto out_of_range" is a "break 'out_of_range" */
        'out_of_range: {
            /*
             * We first parse the string to extract decimal digits and determine the
             * correct decimal weight.  Then convert to NBASE representation.
             */
            /* the char is compared as an unsigned byte; equality is the same */
            match *cp as c_uchar {
                b'+' => {
                    sign = NUMERIC_POS;
                    cp = cp.add(1);
                }

                b'-' => {
                    sign = NUMERIC_NEG;
                    cp = cp.add(1);
                }

                _ => {}
            }

            if *cp == b'.' as c_char {
                have_dp = true;
                cp = cp.add(1);
            }

            if pg_isdigit_ascii(*cp as c_uchar as c_int) == 0 {
                break 'invalid_syntax;
            }

            /*
             * PERF: 19.0 pallocs strlen(cp) + DEC_DIGITS * 2 bytes here and
             * pfrees them below; nothing else sees the buffer.  When the rest
             * of the string is shorter than DECDIGITS_LOCAL - DEC_DIGITS * 2
             * bytes (found by a bounded scan instead of strlen()), a stack
             * buffer at least that large is used instead: the same bytes are
             * written to it and read from it.
             */
            let mut decdigits_local = MaybeUninit::<[c_uchar; DECDIGITS_LOCAL]>::uninit();
            let mut restlen: usize = 0;
            while restlen < DECDIGITS_LOCAL - (DEC_DIGITS * 2) as usize && *cp.add(restlen) != 0 {
                restlen += 1;
            }
            if restlen < DECDIGITS_LOCAL - (DEC_DIGITS * 2) as usize {
                decdigits = decdigits_local.as_mut_ptr() as *mut c_uchar;
            } else {
                /* size_t + int, in size_t */
                decdigits =
                    palloc(strlen(cp).wrapping_add((DEC_DIGITS * 2) as Size)) as *mut c_uchar;
            }

            /* leading padding for digit alignment later */
            memset(decdigits as *mut c_void, 0, DEC_DIGITS as Size);
            i = DEC_DIGITS;

            while *cp != 0 {
                if pg_isdigit_ascii(*cp as c_uchar as c_int) != 0 {
                    /* char - int, in int, stored as unsigned char */
                    *decdigits.offset(i as isize) = (*cp as c_int - b'0' as c_int) as c_uchar;
                    i += 1;
                    cp = cp.add(1);
                    /* both count characters of the string: bounded by its length */
                    if !have_dp {
                        dweight += 1;
                    } else {
                        dscale += 1;
                    }
                } else if *cp == b'.' as c_char {
                    if have_dp {
                        break 'invalid_syntax;
                    }
                    have_dp = true;
                    cp = cp.add(1);
                    /* decimal point must not be followed by underscore */
                    if *cp == b'_' as c_char {
                        break 'invalid_syntax;
                    }
                } else if *cp == b'_' as c_char {
                    /* underscore must be followed by more digits */
                    cp = cp.add(1);
                    if pg_isdigit_ascii(*cp as c_uchar as c_int) == 0 {
                        break 'invalid_syntax;
                    }
                } else {
                    break;
                }
            }

            ddigits = i - DEC_DIGITS;
            /* trailing padding for digit alignment later */
            memset(
                decdigits.offset(i as isize) as *mut c_void,
                0,
                (DEC_DIGITS - 1) as Size,
            );

            /* Handle exponent, if any */
            if *cp == b'e' as c_char || *cp == b'E' as c_char {
                let mut exponent: int64 = 0;
                let mut neg: bool = false;

                /*
                 * At this point, dweight and dscale can't be more than about
                 * INT_MAX/2 due to the MaxAllocSize limit on string length, so
                 * constraining the exponent similarly should be enough to prevent
                 * integer overflow in this function.  If the value is too large to
                 * fit in storage format, make_result() will complain about it later;
                 * for consistency use the same ereport errcode/text as make_result().
                 */

                /* exponent sign */
                cp = cp.add(1);
                if *cp == b'+' as c_char {
                    cp = cp.add(1);
                } else if *cp == b'-' as c_char {
                    neg = true;
                    cp = cp.add(1);
                }

                /* exponent digits */
                if pg_isdigit_ascii(*cp as c_uchar as c_int) == 0 {
                    break 'invalid_syntax;
                }

                while *cp != 0 {
                    if pg_isdigit_ascii(*cp as c_uchar as c_int) != 0 {
                        /*
                         * char - int is an int, added to the int64; exponent is at
                         * most PG_INT32_MAX / 2 before this, so nothing overflows
                         */
                        exponent = exponent * 10 + (*cp as c_int - b'0' as c_int) as int64;
                        cp = cp.add(1);
                        /* the int constant is converted to int64 */
                        if exponent > (PG_INT32_MAX / 2) as int64 {
                            break 'out_of_range;
                        }
                    } else if *cp == b'_' as c_char {
                        /* underscore must be followed by more digits */
                        cp = cp.add(1);
                        if pg_isdigit_ascii(*cp as c_uchar as c_int) == 0 {
                            break 'invalid_syntax;
                        }
                    } else {
                        break;
                    }
                }

                if neg {
                    exponent = -exponent;
                }

                dweight = dweight.wrapping_add(exponent as c_int);
                dscale = dscale.wrapping_sub(exponent as c_int);
                if dscale < 0 {
                    dscale = 0;
                }
            }

            /*
             * Okay, convert pure-decimal representation to base NBASE.  First we need
             * to determine the converted weight and ndigits.  offset is the number of
             * decimal zeroes to insert before the first given digit to have a
             * correctly aligned first NBASE digit.
             */
            if dweight >= 0 {
                weight = dweight
                    .wrapping_add(1)
                    .wrapping_add(DEC_DIGITS)
                    .wrapping_sub(1)
                    / DEC_DIGITS
                    - 1;
            } else {
                weight = -(dweight.wrapping_neg().wrapping_sub(1) / DEC_DIGITS + 1);
            }
            offset = weight
                .wrapping_add(1)
                .wrapping_mul(DEC_DIGITS)
                .wrapping_sub(dweight.wrapping_add(1));
            ndigits = ddigits
                .wrapping_add(offset)
                .wrapping_add(DEC_DIGITS)
                .wrapping_sub(1)
                / DEC_DIGITS;

            alloc_var(dest, ndigits);
            (*dest).sign = sign;
            (*dest).weight = weight;
            (*dest).dscale = dscale;

            i = DEC_DIGITS - offset;
            digits = (*dest).digits;

            /* while (ndigits-- > 0): ndigits is not read after the loop */
            while ndigits > 0 {
                ndigits -= 1;
                /*
                 * #if DEC_DIGITS == 4 (the branch compiled; see NBASE above)
                 *
                 * The unsigned chars are promoted to int; the int is converted
                 * to NumericDigit.
                 */
                *digits = (((*decdigits.offset(i as isize) as c_int * 10
                    + *decdigits.offset((i + 1) as isize) as c_int)
                    * 10
                    + *decdigits.offset((i + 2) as isize) as c_int)
                    * 10
                    + *decdigits.offset((i + 3) as isize) as c_int)
                    as NumericDigit;
                digits = digits.add(1);
                /*
                 * #elif DEC_DIGITS == 2
                 *		*digits++ = decdigits[i] * 10 + decdigits[i + 1];
                 * #elif DEC_DIGITS == 1
                 *		*digits++ = decdigits[i];
                 * #else
                 * #error unsupported NBASE
                 * #endif
                 */
                i += DEC_DIGITS;
            }

            /* PERF: a stack buffer is not freed, see above */
            if decdigits != decdigits_local.as_mut_ptr() as *mut c_uchar {
                pfree(decdigits as *mut c_void);
            }

            /* Strip any leading/trailing zeroes, and normalize weight if zero */
            strip_var(dest);

            /* Return end+1 position for caller */
            *endptr = cp;

            return true;
        }

        /* out_of_range: */
        ereturn!(
            escontext,
            false,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("value overflows numeric format")
        );
    }

    /* invalid_syntax: */
    ereturn!(
        escontext,
        false,
        errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
        errmsg!(
            "invalid input syntax for type %s: \"%s\"",
            c"numeric".as_ptr(),
            str
        )
    );
}

/*
 * Return the numeric value of a single hex digit.
 */
#[inline]
fn xdigit_value(dig: c_char) -> c_int {
    /* the char is promoted to int for the subtractions */
    if dig >= b'0' as c_char && dig <= b'9' as c_char {
        dig as c_int - b'0' as c_int
    } else if dig >= b'a' as c_char && dig <= b'f' as c_char {
        dig as c_int - b'a' as c_int + 10
    } else if dig >= b'A' as c_char && dig <= b'F' as c_char {
        dig as c_int - b'A' as c_int + 10
    } else {
        -1
    }
}

/*
 * set_var_from_non_decimal_integer_str()
 *
 *	Parse a string containing a non-decimal integer
 *
 * This function does not handle leading or trailing spaces.  It returns
 * the end+1 position parsed into *endptr, so that caller can check for
 * trailing spaces/garbage if deemed necessary.
 *
 * cp is the place to actually start parsing; str is what to use in error
 * reports.  The number's sign and base prefix indicator (e.g., "0x") are
 * assumed to have already been parsed, so cp should point to the number's
 * first digit in the base specified.
 *
 * base is expected to be 2, 8 or 16.
 *
 * Returns true on success, false on failure (if escontext points to an
 * ErrorSaveContext; otherwise errors are thrown).
 */
unsafe fn set_var_from_non_decimal_integer_str(
    str: *const c_char,
    mut cp: *const c_char,
    sign: c_int,
    base: c_int,
    dest: *mut NumericVar,
    endptr: *mut *const c_char,
    escontext: *mut Node,
) -> bool {
    pg_func!(set_var_from_non_decimal_integer_str);
    let firstdigit: *const c_char = cp;
    let mut tmp: int64;
    let mut mul: int64;
    let mut tmp_var: NumericVar = zeroed(); /* uninitialized in the C */

    init_var(&raw mut tmp_var);

    zero_var(dest);

    /* each "goto invalid_syntax" is a "break 'invalid_syntax" */
    'invalid_syntax: {
        /* each "goto out_of_range" is a "break 'out_of_range" */
        'out_of_range: {
            /*
             * Process input digits in groups that fit in int64.  Here "tmp" is the
             * value of the digits in the group, and "mul" is base^n, where n is the
             * number of digits in the group.  Thus tmp < mul, and we must start a new
             * group when mul * base threatens to overflow PG_INT64_MAX.
             */
            tmp = 0;
            mul = 1;

            /*
             * tmp < mul <= PG_INT64_MAX / base before each step below, so the
             * int64 arithmetic of the digit steps does not overflow; it is
             * written wrapping all the same, as the C's -fwrapv arithmetic.
             */
            if base == 16 {
                while *cp != 0 {
                    if isxdigit(*cp as c_uchar as c_int) != 0 {
                        if mul > PG_INT64_MAX / 16 {
                            /* Add the contribution from this group of digits */
                            int64_to_numericvar(mul, &raw mut tmp_var);
                            mul_var(dest, &raw const tmp_var, dest, 0);
                            int64_to_numericvar(tmp, &raw mut tmp_var);
                            add_var(dest, &raw const tmp_var, dest);

                            /* Result will overflow if weight overflows int16 */
                            if (*dest).weight > NUMERIC_WEIGHT_MAX {
                                break 'out_of_range;
                            }

                            /* Begin a new group */
                            tmp = 0;
                            mul = 1;
                        }

                        /* the int digit value is converted to int64 */
                        tmp = tmp
                            .wrapping_mul(16)
                            .wrapping_add(xdigit_value(*cp) as int64);
                        cp = cp.add(1);
                        mul = mul.wrapping_mul(16);
                    } else if *cp == b'_' as c_char {
                        /* Underscore must be followed by more digits */
                        cp = cp.add(1);
                        if isxdigit(*cp as c_uchar as c_int) == 0 {
                            break 'invalid_syntax;
                        }
                    } else {
                        break;
                    }
                }
            } else if base == 8 {
                while *cp != 0 {
                    if *cp >= b'0' as c_char && *cp <= b'7' as c_char {
                        if mul > PG_INT64_MAX / 8 {
                            /* Add the contribution from this group of digits */
                            int64_to_numericvar(mul, &raw mut tmp_var);
                            mul_var(dest, &raw const tmp_var, dest, 0);
                            int64_to_numericvar(tmp, &raw mut tmp_var);
                            add_var(dest, &raw const tmp_var, dest);

                            /* Result will overflow if weight overflows int16 */
                            if (*dest).weight > NUMERIC_WEIGHT_MAX {
                                break 'out_of_range;
                            }

                            /* Begin a new group */
                            tmp = 0;
                            mul = 1;
                        }

                        /* char - int is an int, converted to int64 */
                        tmp = tmp
                            .wrapping_mul(8)
                            .wrapping_add((*cp as c_int - b'0' as c_int) as int64);
                        cp = cp.add(1);
                        mul = mul.wrapping_mul(8);
                    } else if *cp == b'_' as c_char {
                        /* Underscore must be followed by more digits */
                        cp = cp.add(1);
                        if *cp < b'0' as c_char || *cp > b'7' as c_char {
                            break 'invalid_syntax;
                        }
                    } else {
                        break;
                    }
                }
            } else if base == 2 {
                while *cp != 0 {
                    if *cp >= b'0' as c_char && *cp <= b'1' as c_char {
                        if mul > PG_INT64_MAX / 2 {
                            /* Add the contribution from this group of digits */
                            int64_to_numericvar(mul, &raw mut tmp_var);
                            mul_var(dest, &raw const tmp_var, dest, 0);
                            int64_to_numericvar(tmp, &raw mut tmp_var);
                            add_var(dest, &raw const tmp_var, dest);

                            /* Result will overflow if weight overflows int16 */
                            if (*dest).weight > NUMERIC_WEIGHT_MAX {
                                break 'out_of_range;
                            }

                            /* Begin a new group */
                            tmp = 0;
                            mul = 1;
                        }

                        /* char - int is an int, converted to int64 */
                        tmp = tmp
                            .wrapping_mul(2)
                            .wrapping_add((*cp as c_int - b'0' as c_int) as int64);
                        cp = cp.add(1);
                        mul = mul.wrapping_mul(2);
                    } else if *cp == b'_' as c_char {
                        /* Underscore must be followed by more digits */
                        cp = cp.add(1);
                        if *cp < b'0' as c_char || *cp > b'1' as c_char {
                            break 'invalid_syntax;
                        }
                    } else {
                        break;
                    }
                }
            } else {
                /* Should never happen; treat as invalid input */
                break 'invalid_syntax;
            }

            /* Check that we got at least one digit */
            if unlikely(cp == firstdigit) {
                break 'invalid_syntax;
            }

            /* Add the contribution from the final group of digits */
            int64_to_numericvar(mul, &raw mut tmp_var);
            mul_var(dest, &raw const tmp_var, dest, 0);
            int64_to_numericvar(tmp, &raw mut tmp_var);
            add_var(dest, &raw const tmp_var, dest);

            if (*dest).weight > NUMERIC_WEIGHT_MAX {
                break 'out_of_range;
            }

            (*dest).sign = sign;

            free_var(&raw mut tmp_var);

            /* Return end+1 position for caller */
            *endptr = cp;

            return true;
        }

        /* out_of_range: */
        ereturn!(
            escontext,
            false,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("value overflows numeric format")
        );
    }

    /* invalid_syntax: */
    ereturn!(
        escontext,
        false,
        errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
        errmsg!(
            "invalid input syntax for type %s: \"%s\"",
            c"numeric".as_ptr(),
            str
        )
    );
}

/*
 * set_var_from_num() -
 *
 *	Convert the packed db format into a variable
 */
unsafe fn set_var_from_num(num: Numeric, dest: *mut NumericVar) {
    let ndigits: c_int;

    /* the size_t is converted to int */
    ndigits = NUMERIC_NDIGITS(num) as c_int;

    alloc_var(dest, ndigits);

    (*dest).weight = NUMERIC_WEIGHT(num);
    (*dest).sign = NUMERIC_SIGN(num);
    (*dest).dscale = NUMERIC_DSCALE(num);

    /* int * size_t, in size_t */
    memcpy(
        (*dest).digits as *mut c_void,
        NUMERIC_DIGITS(num) as *const c_void,
        (ndigits as Size).wrapping_mul(size_of::<NumericDigit>()),
    );
}

/*
 * init_var_from_num() -
 *
 *	Initialize a variable from packed db format. The digits array is not
 *	copied, which saves some cycles when the resulting var is not modified.
 *	Also, there's no need to call free_var(), as long as you don't assign any
 *	other value to it (with set_var_* functions, or by using the var as the
 *	destination of a function like add_var())
 *
 *	CAUTION: Do not modify the digits buffer of a var initialized with this
 *	function, e.g by calling round_var() or trunc_var(), as the changes will
 *	propagate to the original Numeric! It's OK to use it as the destination
 *	argument of one of the calculational functions, though.
 */
unsafe fn init_var_from_num(num: Numeric, dest: *mut NumericVar) {
    /* the size_t is converted to int */
    (*dest).ndigits = NUMERIC_NDIGITS(num) as c_int;
    (*dest).weight = NUMERIC_WEIGHT(num);
    (*dest).sign = NUMERIC_SIGN(num);
    (*dest).dscale = NUMERIC_DSCALE(num);
    (*dest).digits = NUMERIC_DIGITS(num);
    (*dest).buf = null_mut(); /* digits array is not palloc'd */
}

/*
 * set_var_from_var() -
 *
 *	Copy one variable into another
 */
unsafe fn set_var_from_var(value: *const NumericVar, dest: *mut NumericVar) {
    let newbuf: *mut NumericDigit;

    newbuf = digitbuf_alloc((*value).ndigits.wrapping_add(1));
    *newbuf.add(0) = 0; /* spare digit for rounding */
    if (*value).ndigits > 0 {
        /* else value->digits might be null */
        /* int * size_t, in size_t */
        memcpy(
            newbuf.add(1) as *mut c_void,
            (*value).digits as *const c_void,
            ((*value).ndigits as Size).wrapping_mul(size_of::<NumericDigit>()),
        );
    }

    digitbuf_free((*dest).buf);

    memmove(
        dest as *mut c_void,
        value as *const c_void,
        size_of::<NumericVar>(),
    );
    (*dest).buf = newbuf;
    (*dest).digits = newbuf.add(1);
}

/*
 * get_str_from_var() -
 *
 *	Convert a var to text representation (guts of numeric_out).
 *	The var is displayed to the number of digits indicated by its dscale.
 *	Returns a palloc'd string.
 */
/*
 * PERF: the decimal characters of a base-NBASE digit, for get_str_from_var().
 * 19.0 computes each of the four characters with a division by 1000, 100 or
 * 10; for a digit from 0 to 9999 this writes the same characters from a
 * table of the two-character strings "00" to "99": the digit's high and low
 * halves are dig / 100 and dig % 100.  With suppress (the first digit
 * before the decimal point) 19.0 leaves out the leading zero characters but
 * always writes the last one; so does this.  Returns the advanced pointer.
 */
static DEC_DIGIT_PAIRS: [u8; 200] = *b"\
0001020304050607080910111213141516171819\
2021222324252627282930313233343536373839\
4041424344454647484950515253545556575859\
6061626364656667686970717273747576777879\
8081828384858687888990919293949596979899";

#[inline(always)]
unsafe fn put_dec_digits(cp: *mut c_char, dig: u32, suppress: bool) -> *mut c_char {
    let hi: usize = (dig / 100) as usize;
    let lo: usize = (dig % 100) as usize;
    let pairs: *const u8 = DEC_DIGIT_PAIRS.as_ptr();
    let cp: *mut u8 = cp as *mut u8;

    if !suppress || dig >= 1000 {
        core::ptr::copy_nonoverlapping(pairs.add(hi * 2), cp, 2);
        core::ptr::copy_nonoverlapping(pairs.add(lo * 2), cp.add(2), 2);
        cp.add(4) as *mut c_char
    } else if dig >= 100 {
        *cp = b'0' + hi as u8;
        core::ptr::copy_nonoverlapping(pairs.add(lo * 2), cp.add(1), 2);
        cp.add(3) as *mut c_char
    } else if dig >= 10 {
        core::ptr::copy_nonoverlapping(pairs.add(lo * 2), cp, 2);
        cp.add(2) as *mut c_char
    } else {
        *cp = b'0' + lo as u8;
        cp.add(1) as *mut c_char
    }
}

unsafe fn get_str_from_var(var: *const NumericVar) -> *mut c_char {
    let dscale: c_int;
    let str: *mut c_char;
    let mut cp: *mut c_char;
    let endcp: *mut c_char;
    let mut i: c_int;
    let mut d: c_int;
    let mut dig: NumericDigit;

    /* #if DEC_DIGITS > 1 */
    let mut d1: NumericDigit;
    /* #endif */

    dscale = (*var).dscale;

    /*
     * Allocate space for the result.
     *
     * i is set to the # of decimal digits before decimal point. dscale is the
     * # of decimal digits we will print after decimal point. We may generate
     * as many as DEC_DIGITS-1 excess digits at the end, and in addition we
     * need room for sign, decimal point, null terminator.
     */
    i = (*var).weight.wrapping_add(1).wrapping_mul(DEC_DIGITS);
    if i <= 0 {
        i = 1;
    }

    /* the int sum is converted to size_t */
    str = palloc(
        i.wrapping_add(dscale)
            .wrapping_add(DEC_DIGITS)
            .wrapping_add(2) as Size,
    ) as *mut c_char;
    cp = str;

    /*
     * Output a dash for negative values
     */
    if (*var).sign == NUMERIC_NEG {
        *cp = b'-' as c_char;
        cp = cp.add(1);
    }

    /*
     * Output all digits before the decimal point
     */
    if (*var).weight < 0 {
        d = (*var).weight + 1;
        *cp = b'0' as c_char;
        cp = cp.add(1);
    } else {
        d = 0;
        while d <= (*var).weight {
            dig = if d < (*var).ndigits {
                *(*var).digits.offset(d as isize)
            } else {
                0
            };
            /*
             * PERF: for a valid digit (0 to NBASE - 1) the four characters
             * below come from a table of two-digit pairs, see
             * put_dec_digits(); any other digit takes 19.0's code.
             */
            if (dig as u16) < NBASE as u16 {
                cp = put_dec_digits(cp, dig as u32, d == 0);
                d += 1;
                continue;
            }
            /* In the first digit, suppress extra leading decimal zeroes */
            /*
             * #if DEC_DIGITS == 4 (the branch compiled)
             *
             * The digits are promoted to int; each int result is converted
             * back to NumericDigit, and to char.
             */
            {
                let mut putit: bool = d > 0;

                d1 = (dig as c_int / 1000) as NumericDigit;
                dig = (dig as c_int - d1 as c_int * 1000) as NumericDigit;
                putit |= d1 > 0;
                if putit {
                    *cp = (d1 as c_int + b'0' as c_int) as c_char;
                    cp = cp.add(1);
                }
                d1 = (dig as c_int / 100) as NumericDigit;
                dig = (dig as c_int - d1 as c_int * 100) as NumericDigit;
                putit |= d1 > 0;
                if putit {
                    *cp = (d1 as c_int + b'0' as c_int) as c_char;
                    cp = cp.add(1);
                }
                d1 = (dig as c_int / 10) as NumericDigit;
                dig = (dig as c_int - d1 as c_int * 10) as NumericDigit;
                putit |= d1 > 0;
                if putit {
                    *cp = (d1 as c_int + b'0' as c_int) as c_char;
                    cp = cp.add(1);
                }
                *cp = (dig as c_int + b'0' as c_int) as c_char;
                cp = cp.add(1);
            }
            /*
             * #elif DEC_DIGITS == 2
             *			d1 = dig / 10;
             *			dig -= d1 * 10;
             *			if (d1 > 0 || d > 0)
             *				*cp++ = d1 + '0';
             *			*cp++ = dig + '0';
             * #elif DEC_DIGITS == 1
             *			*cp++ = dig + '0';
             * #else
             * #error unsupported NBASE
             * #endif
             */
            d += 1;
        }
    }

    /*
     * If requested, output a decimal point and all the digits that follow it.
     * We initially put out a multiple of DEC_DIGITS digits, then truncate if
     * needed.
     */
    if dscale > 0 {
        *cp = b'.' as c_char;
        cp = cp.add(1);
        endcp = cp.offset(dscale as isize);
        i = 0;
        while i < dscale {
            dig = if d >= 0 && d < (*var).ndigits {
                *(*var).digits.offset(d as isize)
            } else {
                0
            };
            /* PERF: as above, see put_dec_digits() */
            if (dig as u16) < NBASE as u16 {
                cp = put_dec_digits(cp, dig as u32, false);
                d += 1;
                i += DEC_DIGITS;
                continue;
            }
            /* #if DEC_DIGITS == 4 (the branch compiled; conversions as above) */
            d1 = (dig as c_int / 1000) as NumericDigit;
            dig = (dig as c_int - d1 as c_int * 1000) as NumericDigit;
            *cp = (d1 as c_int + b'0' as c_int) as c_char;
            cp = cp.add(1);
            d1 = (dig as c_int / 100) as NumericDigit;
            dig = (dig as c_int - d1 as c_int * 100) as NumericDigit;
            *cp = (d1 as c_int + b'0' as c_int) as c_char;
            cp = cp.add(1);
            d1 = (dig as c_int / 10) as NumericDigit;
            dig = (dig as c_int - d1 as c_int * 10) as NumericDigit;
            *cp = (d1 as c_int + b'0' as c_int) as c_char;
            cp = cp.add(1);
            *cp = (dig as c_int + b'0' as c_int) as c_char;
            cp = cp.add(1);
            /*
             * #elif DEC_DIGITS == 2
             *			d1 = dig / 10;
             *			dig -= d1 * 10;
             *			*cp++ = d1 + '0';
             *			*cp++ = dig + '0';
             * #elif DEC_DIGITS == 1
             *			*cp++ = dig + '0';
             * #else
             * #error unsupported NBASE
             * #endif
             */
            d += 1;
            i += DEC_DIGITS;
        }
        cp = endcp;
    }

    /*
     * terminate the string and return it
     */
    *cp = b'\0' as c_char;
    str
}

/*
 * get_str_from_var_sci() -
 *
 *	Convert a var to a normalised scientific notation text representation.
 *	This function does the heavy lifting for numeric_out_sci().
 *
 *	This notation has the general form a * 10^b, where a is known as the
 *	"significand" and b is known as the "exponent".
 *
 *	Because we can't do superscript in ASCII (and because we want to copy
 *	printf's behaviour) we display the exponent using E notation, with a
 *	minimum of two exponent digits.
 *
 *	For example, the value 1234 could be output as 1.2e+03.
 *
 *	We assume that the exponent can fit into an int32.
 *
 *	rscale is the number of decimal digits desired after the decimal point in
 *	the output, negative values will be treated as meaning zero.
 *
 *	Returns a palloc'd string.
 */
unsafe fn get_str_from_var_sci(var: *const NumericVar, mut rscale: c_int) -> *mut c_char {
    let mut exponent: int32;
    let mut tmp_var: NumericVar = zeroed(); /* uninitialized in the C */
    let len: Size;
    let str: *mut c_char;
    let sig_out: *mut c_char;

    if rscale < 0 {
        rscale = 0;
    }

    /*
     * Determine the exponent of this number in normalised form.
     *
     * This is the exponent required to represent the number with only one
     * significant digit before the decimal place.
     */
    if (*var).ndigits > 0 {
        exponent = (*var).weight.wrapping_add(1).wrapping_mul(DEC_DIGITS);

        /*
         * Compensate for leading decimal zeroes in the first numeric digit by
         * decrementing the exponent.
         */
        /*
         * The digit is converted to double.  A var with a leading zero digit
         * (a stored value that is not normalised) gives log10(0) = -Inf, which
         * C's (int) leaves undefined: the conversion is the compiled C's.
         */
        exponent = exponent.wrapping_sub(DEC_DIGITS.wrapping_sub(
            pg_sys::cconv::double_to_int_as_c(log10(*(*var).digits.add(0) as c_double)),
        ));
    } else {
        /*
         * If var has no digits, then it must be zero.
         *
         * Zero doesn't technically have a meaningful exponent in normalised
         * notation, but we just display the exponent as zero for consistency
         * of output.
         */
        exponent = 0;
    }

    /*
     * Divide var by 10^exponent to get the significand, rounding to rscale
     * decimal digits in the process.
     */
    init_var(&raw mut tmp_var);

    power_ten_int(exponent, &raw mut tmp_var);
    div_var(
        var,
        &raw const tmp_var,
        &raw mut tmp_var,
        rscale,
        true,
        true,
    );
    sig_out = get_str_from_var(&raw const tmp_var);

    free_var(&raw mut tmp_var);

    /*
     * Allocate space for the result.
     *
     * In addition to the significand, we need room for the exponent
     * decoration ("e"), the sign of the exponent, up to 10 digits for the
     * exponent itself, and of course the null terminator.
     */
    len = strlen(sig_out) + 13;
    str = palloc(len) as *mut c_char;
    snprintf!(str, len, "%se%+03d", sig_out, exponent);

    pfree(sig_out as *mut c_void);

    str
}

/*
 * numericvar_serialize - serialize NumericVar to binary format
 *
 * At variable level, no checks are performed on the weight or dscale, allowing
 * us to pass around intermediate values with higher precision than supported
 * by the numeric type.  Note: this is incompatible with numeric_send/recv(),
 * which use 16-bit integers for these fields.
 */
unsafe fn numericvar_serialize(buf: StringInfo, var: *const NumericVar) {
    let mut i: c_int;

    /* each int is converted to the uint32 parameter */
    pq_sendint32(buf, (*var).ndigits as uint32);
    pq_sendint32(buf, (*var).weight as uint32);
    pq_sendint32(buf, (*var).sign as uint32);
    pq_sendint32(buf, (*var).dscale as uint32);
    i = 0;
    while i < (*var).ndigits {
        /* the NumericDigit is converted to the uint16 parameter */
        pq_sendint16(buf, *(*var).digits.offset(i as isize) as uint16);
        i += 1;
    }
}

/*
 * numericvar_deserialize - deserialize binary format to NumericVar
 */
unsafe fn numericvar_deserialize(buf: StringInfo, var: *mut NumericVar) {
    let len: c_int;
    let mut i: c_int;

    /* the unsigned int results are converted to int, and to NumericDigit */
    len = pq_getmsgint(buf, size_of::<int32>() as c_int) as c_int;

    alloc_var(var, len); /* sets var->ndigits */

    (*var).weight = pq_getmsgint(buf, size_of::<int32>() as c_int) as c_int;
    (*var).sign = pq_getmsgint(buf, size_of::<int32>() as c_int) as c_int;
    (*var).dscale = pq_getmsgint(buf, size_of::<int32>() as c_int) as c_int;
    i = 0;
    while i < len {
        *(*var).digits.offset(i as isize) =
            pq_getmsgint(buf, size_of::<int16>() as c_int) as NumericDigit;
        i += 1;
    }
}

/*
 * duplicate_numeric() - copy a packed-format Numeric
 *
 * This will handle NaN and Infinity cases.
 */
unsafe fn duplicate_numeric(num: Numeric) -> Numeric {
    let res: Numeric;

    res = palloc(VARSIZE(num)) as Numeric;
    memcpy(res as *mut c_void, num as *const c_void, VARSIZE(num));
    res
}

/*
 * make_result_safe() -
 *
 *	Create the packed db numeric format in palloc()'d memory from
 *	a variable.  This will handle NaN and Infinity cases.
 */
unsafe fn make_result_safe(var: *const NumericVar, escontext: *mut Node) -> Numeric {
    pg_func!(make_result_safe);
    let result: Numeric;
    let mut digits: *mut NumericDigit = (*var).digits;
    let mut weight: c_int = (*var).weight;
    let mut sign: c_int = (*var).sign;
    let mut n: c_int;
    let len: Size;

    if (sign & NUMERIC_SIGN_MASK) == NUMERIC_SPECIAL {
        /*
         * Verify valid special value.  This could be just an Assert, perhaps,
         * but it seems worthwhile to expend a few cycles to ensure that we
         * never write any nonzero reserved bits to disk.
         */
        if !(sign == NUMERIC_NAN || sign == NUMERIC_PINF || sign == NUMERIC_NINF) {
            /* the int is passed for %x */
            elog!(ERROR, "invalid numeric sign value 0x%x", sign as c_uint);
        }

        result = palloc(NUMERIC_HDRSZ_SHORT) as Numeric;

        SET_VARSIZE(result, NUMERIC_HDRSZ_SHORT);
        /* the int is converted to the uint16 field */
        (*result).choice.n_header = sign as uint16;
        /* the header word is all we need */

        dump_numeric(c"make_result()".as_ptr(), result);
        return result;
    }

    n = (*var).ndigits;

    /* truncate leading zeroes */
    while n > 0 && *digits == 0 {
        digits = digits.add(1);
        weight = weight.wrapping_sub(1);
        n -= 1;
    }
    /* truncate trailing zeroes */
    while n > 0 && *digits.offset((n - 1) as isize) == 0 {
        n -= 1;
    }

    /* If zero result, force to weight=0 and positive sign */
    if n == 0 {
        weight = 0;
        sign = NUMERIC_POS;
    }

    /* Build the result */
    if NUMERIC_CAN_BE_SHORT((*var).dscale, weight) {
        /* int * size_t, in size_t */
        len = NUMERIC_HDRSZ_SHORT.wrapping_add((n as Size).wrapping_mul(size_of::<NumericDigit>()));
        result = palloc(len) as Numeric;
        SET_VARSIZE(result, len);
        /* the int expression is converted to the uint16 field */
        (*result).choice.n_short.n_header = ((if sign == NUMERIC_NEG {
            NUMERIC_SHORT | NUMERIC_SHORT_SIGN_MASK
        } else {
            NUMERIC_SHORT
        }) | ((*var).dscale << NUMERIC_SHORT_DSCALE_SHIFT)
            | (if weight < 0 {
                NUMERIC_SHORT_WEIGHT_SIGN_MASK
            } else {
                0
            })
            | (weight & NUMERIC_SHORT_WEIGHT_MASK))
            as uint16;
    } else {
        /* int * size_t, in size_t */
        len = NUMERIC_HDRSZ.wrapping_add((n as Size).wrapping_mul(size_of::<NumericDigit>()));
        result = palloc(len) as Numeric;
        SET_VARSIZE(result, len);
        /* the ints are converted to the uint16 and int16 fields */
        (*result).choice.n_long.n_sign_dscale =
            (sign | ((*var).dscale & NUMERIC_DSCALE_MASK)) as uint16;
        (*result).choice.n_long.n_weight = weight as int16;
    }

    /* the int is converted to size_t for the comparison */
    Assert!(NUMERIC_NDIGITS(result) == n as Size);
    if n > 0 {
        /* PERF: copy_small() is memcpy() for these few bytes */
        copy_small(
            NUMERIC_DIGITS(result) as *mut u8,
            digits as *const u8,
            (n as Size).wrapping_mul(size_of::<NumericDigit>()),
        );
    }

    /* Check for overflow of int16 fields */
    if NUMERIC_WEIGHT(result) != weight || NUMERIC_DSCALE(result) != (*var).dscale {
        ereturn!(
            escontext,
            null_mut(),
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("value overflows numeric format")
        );
    }

    dump_numeric(c"make_result()".as_ptr(), result);
    result
}

/*
 * make_result() -
 *
 *	An interface to make_result_safe() without "escontext" argument.
 */
unsafe fn make_result(var: *const NumericVar) -> Numeric {
    make_result_safe(var, null_mut())
}

/*
 * apply_typmod() -
 *
 *	Do bounds checking and rounding according to the specified typmod.
 *	Note that this is only applied to normal finite values.
 *
 * Returns true on success, false on failure (if escontext points to an
 * ErrorSaveContext; otherwise errors are thrown).
 */
unsafe fn apply_typmod(var: *mut NumericVar, typmod: int32, escontext: *mut Node) -> bool {
    pg_func!(apply_typmod);
    let precision: c_int;
    let scale: c_int;
    let maxdigits: c_int;
    let mut ddigits: c_int;
    let mut i: c_int;

    /* Do nothing if we have an invalid typmod */
    if !is_valid_numeric_typmod(typmod) {
        return true;
    }

    precision = numeric_typmod_precision(typmod);
    scale = numeric_typmod_scale(typmod);
    maxdigits = precision - scale;

    /* Round to target scale (and set var->dscale) */
    round_var(var, scale);

    /* but don't allow var->dscale to be negative */
    if (*var).dscale < 0 {
        (*var).dscale = 0;
    }

    /*
     * Check for overflow - note we can't do this before rounding, because
     * rounding could raise the weight.  Also note that the var's weight could
     * be inflated by leading zeroes, which will be stripped before storage
     * but perhaps might not have been yet. In any case, we must recognize a
     * true zero, whose weight doesn't mean anything.
     */
    ddigits = (*var).weight.wrapping_add(1).wrapping_mul(DEC_DIGITS);
    if ddigits > maxdigits {
        /* Determine true weight; and check for all-zero result */
        i = 0;
        while i < (*var).ndigits {
            let dig: NumericDigit = *(*var).digits.offset(i as isize);

            if dig != 0 {
                /* Adjust for any high-order decimal zero digits */
                /* #if DEC_DIGITS == 4 (the branch compiled) */
                if dig < 10 {
                    ddigits = ddigits.wrapping_sub(3);
                } else if dig < 100 {
                    ddigits = ddigits.wrapping_sub(2);
                } else if dig < 1000 {
                    ddigits = ddigits.wrapping_sub(1);
                }
                /*
                 * #elif DEC_DIGITS == 2
                 *				if (dig < 10)
                 *					ddigits -= 1;
                 * #elif DEC_DIGITS == 1
                 *				/* no adjustment */
                 * #else
                 * #error unsupported NBASE
                 * #endif
                 */
                if ddigits > maxdigits {
                    ereturn!(
                        escontext,
                        false,
                        errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                        errmsg!("numeric field overflow"),
                        errdetail!(
                            "A field with precision %d, scale %d must round to an absolute value less than %s%d.",
                            precision,
                            scale,
                            /* Display 10^0 as 1 */
                            if maxdigits != 0 {
                                c"10^".as_ptr()
                            } else {
                                c"".as_ptr()
                            },
                            if maxdigits != 0 { maxdigits } else { 1 }
                        )
                    );
                }
                break;
            }
            ddigits = ddigits.wrapping_sub(DEC_DIGITS);
            i += 1;
        }
    }

    true
}

/*
 * apply_typmod_special() -
 *
 *	Do bounds checking according to the specified typmod, for an Inf or NaN.
 *	For convenience of most callers, the value is presented in packed form.
 *
 * Returns true on success, false on failure (if escontext points to an
 * ErrorSaveContext; otherwise errors are thrown).
 */
unsafe fn apply_typmod_special(num: Numeric, typmod: int32, escontext: *mut Node) -> bool {
    pg_func!(apply_typmod_special);
    let precision: c_int;
    let scale: c_int;

    Assert!(NUMERIC_IS_SPECIAL(num)); /* caller error if not */

    /*
     * NaN is allowed regardless of the typmod; that's rather dubious perhaps,
     * but it's a longstanding behavior.  Inf is rejected if we have any
     * typmod restriction, since an infinity shouldn't be claimed to fit in
     * any finite number of digits.
     */
    if NUMERIC_IS_NAN(num) {
        return true;
    }

    /* Do nothing if we have a default typmod (-1) */
    if !is_valid_numeric_typmod(typmod) {
        return true;
    }

    precision = numeric_typmod_precision(typmod);
    scale = numeric_typmod_scale(typmod);

    ereturn!(
        escontext,
        false,
        errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
        errmsg!("numeric field overflow"),
        errdetail!(
            "A field with precision %d, scale %d cannot hold an infinite value.",
            precision,
            scale
        )
    );
}

/*
 * Convert numeric to int8, rounding if needed.
 *
 * If overflow, return false (no error is raised).  Return true if okay.
 */
unsafe fn numericvar_to_int64(var: *const NumericVar, result: *mut int64) -> bool {
    let digits: *mut NumericDigit;
    let ndigits: c_int;
    let weight: c_int;
    let mut i: c_int;
    let mut val: int64;
    let neg: bool;
    let mut rounded: NumericVar = zeroed(); /* uninitialized in the C */

    /* Round to nearest integer */
    init_var(&raw mut rounded);
    set_var_from_var(var, &raw mut rounded);
    round_var(&raw mut rounded, 0);

    /* Check for zero input */
    strip_var(&raw mut rounded);
    ndigits = rounded.ndigits;
    if ndigits == 0 {
        *result = 0;
        free_var(&raw mut rounded);
        return true;
    }

    /*
     * For input like 10000000000, we must treat stripped digits as real. So
     * the loop assumes there are weight+1 digits before the decimal point.
     */
    weight = rounded.weight;
    Assert!(weight >= 0 && ndigits <= weight.wrapping_add(1));

    /*
     * Construct the result. To avoid issues with converting a value
     * corresponding to INT64_MIN (which can't be represented as a positive 64
     * bit two's complement integer), accumulate value as a negative number.
     */
    digits = rounded.digits;
    neg = rounded.sign == NUMERIC_NEG;
    /* the digit is promoted to int and negated; the int is converted to int64 */
    val = -(*digits.add(0) as c_int) as int64;
    i = 1;
    while i <= weight {
        /* the int NBASE is converted to the int64 parameter */
        if unlikely(pg_mul_s64_overflow(val, NBASE as int64, &raw mut val)) {
            free_var(&raw mut rounded);
            return false;
        }

        if i < ndigits {
            /* the digit is converted to the int64 parameter */
            if unlikely(pg_sub_s64_overflow(
                val,
                *digits.offset(i as isize) as int64,
                &raw mut val,
            )) {
                free_var(&raw mut rounded);
                return false;
            }
        }
        i += 1;
    }

    free_var(&raw mut rounded);

    if !neg {
        if unlikely(val == PG_INT64_MIN) {
            return false;
        }
        val = -val;
    }
    *result = val;

    true
}

/*
 * Convert int8 value to numeric.
 */
unsafe fn int64_to_numericvar(val: int64, var: *mut NumericVar) {
    let mut uval: uint64;
    let mut newuval: uint64;
    let mut ptr: *mut NumericDigit;
    let mut ndigits: c_int;

    /* int64 can require at most 19 decimal digits; add one for safety */
    alloc_var(var, 20 / DEC_DIGITS);
    if val < 0 {
        (*var).sign = NUMERIC_NEG;
        uval = pg_abs_s64(val);
    } else {
        (*var).sign = NUMERIC_POS;
        uval = val as uint64;
    }
    (*var).dscale = 0;
    if val == 0 {
        (*var).ndigits = 0;
        (*var).weight = 0;
        return;
    }
    ptr = (*var).digits.offset((*var).ndigits as isize);
    ndigits = 0;
    loop {
        ptr = ptr.sub(1);
        ndigits += 1;
        /* the int NBASE is converted to uint64; newuval * NBASE <= uval */
        newuval = uval / NBASE as uint64;
        *ptr = (uval - newuval * NBASE as uint64) as NumericDigit;
        uval = newuval;
        if uval == 0 {
            break;
        }
    }
    (*var).digits = ptr;
    (*var).ndigits = ndigits;
    (*var).weight = ndigits - 1;
}

/*
 * Convert numeric to uint64, rounding if needed.
 *
 * If overflow, return false (no error is raised).  Return true if okay.
 */
unsafe fn numericvar_to_uint64(var: *const NumericVar, result: *mut uint64) -> bool {
    let digits: *mut NumericDigit;
    let ndigits: c_int;
    let weight: c_int;
    let mut i: c_int;
    let mut val: uint64;
    let mut rounded: NumericVar = zeroed(); /* uninitialized in the C */

    /* Round to nearest integer */
    init_var(&raw mut rounded);
    set_var_from_var(var, &raw mut rounded);
    round_var(&raw mut rounded, 0);

    /* Check for zero input */
    strip_var(&raw mut rounded);
    ndigits = rounded.ndigits;
    if ndigits == 0 {
        *result = 0;
        free_var(&raw mut rounded);
        return true;
    }

    /* Check for negative input */
    if rounded.sign == NUMERIC_NEG {
        free_var(&raw mut rounded);
        return false;
    }

    /*
     * For input like 10000000000, we must treat stripped digits as real. So
     * the loop assumes there are weight+1 digits before the decimal point.
     */
    weight = rounded.weight;
    Assert!(weight >= 0 && ndigits <= weight.wrapping_add(1));

    /* Construct the result */
    digits = rounded.digits;
    /* the NumericDigit is converted to uint64 */
    val = *digits.add(0) as uint64;
    i = 1;
    while i <= weight {
        /* the int NBASE is converted to the uint64 parameter */
        if unlikely(pg_mul_u64_overflow(val, NBASE as uint64, &raw mut val)) {
            free_var(&raw mut rounded);
            return false;
        }

        if i < ndigits {
            /* the digit is converted to the uint64 parameter */
            if unlikely(pg_add_u64_overflow(
                val,
                *digits.offset(i as isize) as uint64,
                &raw mut val,
            )) {
                free_var(&raw mut rounded);
                return false;
            }
        }
        i += 1;
    }

    free_var(&raw mut rounded);

    *result = val;

    true
}

/*
 * Convert 128 bit integer to numeric.
 */
unsafe fn int128_to_numericvar(mut val: INT128, var: *mut NumericVar) {
    let sign: c_int;
    let mut ptr: *mut NumericDigit;
    let mut ndigits: c_int;
    let mut dig: int32 = 0; /* set by int128_div_mod_int32 */

    /* int128 can require at most 39 decimal digits; add one for safety */
    alloc_var(var, 40 / DEC_DIGITS);
    sign = int128_sign(val);
    (*var).sign = if sign < 0 { NUMERIC_NEG } else { NUMERIC_POS };
    (*var).dscale = 0;
    if sign == 0 {
        (*var).ndigits = 0;
        (*var).weight = 0;
        return;
    }
    ptr = (*var).digits.offset((*var).ndigits as isize);
    ndigits = 0;
    loop {
        ptr = ptr.sub(1);
        ndigits += 1;
        /* the int NBASE is converted to the int32 parameter */
        int128_div_mod_int32(&raw mut val, NBASE, &raw mut dig);
        *ptr = abs(dig) as NumericDigit;
        if int128_is_zero(val) {
            break;
        }
    }
    (*var).digits = ptr;
    (*var).ndigits = ndigits;
    (*var).weight = ndigits - 1;
}

/*
 * Convert a NumericVar to float8; if out of range, return +/- HUGE_VAL
 */
unsafe fn numericvar_to_double_no_overflow(var: *const NumericVar) -> c_double {
    pg_func!(numericvar_to_double_no_overflow);
    let tmp: *mut c_char;
    let val: c_double;
    let mut endptr: *mut c_char = null_mut(); /* set by strtod */

    tmp = get_str_from_var(var);

    /* unlike float8in, we ignore ERANGE from strtod */
    val = strtod(tmp, &raw mut endptr);
    if *endptr != b'\0' as c_char {
        /* shouldn't happen ... */
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!(
                "invalid input syntax for type %s: \"%s\"",
                c"double precision".as_ptr(),
                tmp
            )
        );
    }

    pfree(tmp as *mut c_void);

    val
}

/*
 * cmp_var() -
 *
 *	Compare two values on variable level.  We assume zeroes have been
 *	truncated to no digits.
 */
unsafe fn cmp_var(var1: *const NumericVar, var2: *const NumericVar) -> c_int {
    cmp_var_common(
        (*var1).digits,
        (*var1).ndigits,
        (*var1).weight,
        (*var1).sign,
        (*var2).digits,
        (*var2).ndigits,
        (*var2).weight,
        (*var2).sign,
    )
}

/*
 * cmp_var_common() -
 *
 *	Main routine of cmp_var(). This function can be used by both
 *	NumericVar and Numeric.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn cmp_var_common(
    var1digits: *const NumericDigit,
    var1ndigits: c_int,
    var1weight: c_int,
    var1sign: c_int,
    var2digits: *const NumericDigit,
    var2ndigits: c_int,
    var2weight: c_int,
    var2sign: c_int,
) -> c_int {
    if var1ndigits == 0 {
        if var2ndigits == 0 {
            return 0;
        }
        if var2sign == NUMERIC_NEG {
            return 1;
        }
        return -1;
    }
    if var2ndigits == 0 {
        if var1sign == NUMERIC_POS {
            return 1;
        }
        return -1;
    }

    if var1sign == NUMERIC_POS {
        if var2sign == NUMERIC_NEG {
            return 1;
        }
        return cmp_abs_common(
            var1digits,
            var1ndigits,
            var1weight,
            var2digits,
            var2ndigits,
            var2weight,
        );
    }

    if var2sign == NUMERIC_POS {
        return -1;
    }

    cmp_abs_common(
        var2digits,
        var2ndigits,
        var2weight,
        var1digits,
        var1ndigits,
        var1weight,
    )
}

/*
 * add_var() -
 *
 *	Full version of add functionality on variable level (handling signs).
 *	result might point to one of the operands too without danger.
 */
/* PERF: the body of add_var() is add_var_sb(), with no scratch buffer. */
unsafe fn add_var(var1: *const NumericVar, var2: *const NumericVar, result: *mut NumericVar) {
    add_var_sb(var1, var2, result, null_mut(), 0)
}

/*
 * PERF: add_var() with an optional scratch digit buffer, see
 * scratch_digitbuf_alloc().
 */
unsafe fn add_var_sb(
    var1: *const NumericVar,
    var2: *const NumericVar,
    result: *mut NumericVar,
    sbuf: *mut NumericDigit,
    slen: c_int,
) {
    /*
     * Decide on the signs of the two variables what to do
     */
    if (*var1).sign == NUMERIC_POS {
        if (*var2).sign == NUMERIC_POS {
            /*
             * Both are positive result = +(ABS(var1) + ABS(var2))
             */
            add_abs_sb(var1, var2, result, sbuf, slen);
            (*result).sign = NUMERIC_POS;
        } else {
            /*
             * var1 is positive, var2 is negative Must compare absolute values
             */
            match cmp_abs(var1, var2) {
                0 => {
                    /* ----------
                     * ABS(var1) == ABS(var2)
                     * result = ZERO
                     * ----------
                     */
                    zero_var(result);
                    (*result).dscale = Max((*var1).dscale, (*var2).dscale);
                }

                1 => {
                    /* ----------
                     * ABS(var1) > ABS(var2)
                     * result = +(ABS(var1) - ABS(var2))
                     * ----------
                     */
                    sub_abs_sb(var1, var2, result, sbuf, slen);
                    (*result).sign = NUMERIC_POS;
                }

                -1 => {
                    /* ----------
                     * ABS(var1) < ABS(var2)
                     * result = -(ABS(var2) - ABS(var1))
                     * ----------
                     */
                    sub_abs_sb(var2, var1, result, sbuf, slen);
                    (*result).sign = NUMERIC_NEG;
                }

                /* the C's switch has no other case */
                _ => {}
            }
        }
    } else {
        if (*var2).sign == NUMERIC_POS {
            /* ----------
             * var1 is negative, var2 is positive
             * Must compare absolute values
             * ----------
             */
            match cmp_abs(var1, var2) {
                0 => {
                    /* ----------
                     * ABS(var1) == ABS(var2)
                     * result = ZERO
                     * ----------
                     */
                    zero_var(result);
                    (*result).dscale = Max((*var1).dscale, (*var2).dscale);
                }

                1 => {
                    /* ----------
                     * ABS(var1) > ABS(var2)
                     * result = -(ABS(var1) - ABS(var2))
                     * ----------
                     */
                    sub_abs_sb(var1, var2, result, sbuf, slen);
                    (*result).sign = NUMERIC_NEG;
                }

                -1 => {
                    /* ----------
                     * ABS(var1) < ABS(var2)
                     * result = +(ABS(var2) - ABS(var1))
                     * ----------
                     */
                    sub_abs_sb(var2, var1, result, sbuf, slen);
                    (*result).sign = NUMERIC_POS;
                }

                /* the C's switch has no other case */
                _ => {}
            }
        } else {
            /* ----------
             * Both are negative
             * result = -(ABS(var1) + ABS(var2))
             * ----------
             */
            add_abs_sb(var1, var2, result, sbuf, slen);
            (*result).sign = NUMERIC_NEG;
        }
    }
}

/*
 * sub_var() -
 *
 *	Full version of sub functionality on variable level (handling signs).
 *	result might point to one of the operands too without danger.
 */
/* PERF: the body of sub_var() is sub_var_sb(), with no scratch buffer. */
unsafe fn sub_var(var1: *const NumericVar, var2: *const NumericVar, result: *mut NumericVar) {
    sub_var_sb(var1, var2, result, null_mut(), 0)
}

/*
 * PERF: sub_var() with an optional scratch digit buffer, see
 * scratch_digitbuf_alloc().
 */
unsafe fn sub_var_sb(
    var1: *const NumericVar,
    var2: *const NumericVar,
    result: *mut NumericVar,
    sbuf: *mut NumericDigit,
    slen: c_int,
) {
    /*
     * Decide on the signs of the two variables what to do
     */
    if (*var1).sign == NUMERIC_POS {
        if (*var2).sign == NUMERIC_NEG {
            /* ----------
             * var1 is positive, var2 is negative
             * result = +(ABS(var1) + ABS(var2))
             * ----------
             */
            add_abs_sb(var1, var2, result, sbuf, slen);
            (*result).sign = NUMERIC_POS;
        } else {
            /* ----------
             * Both are positive
             * Must compare absolute values
             * ----------
             */
            match cmp_abs(var1, var2) {
                0 => {
                    /* ----------
                     * ABS(var1) == ABS(var2)
                     * result = ZERO
                     * ----------
                     */
                    zero_var(result);
                    (*result).dscale = Max((*var1).dscale, (*var2).dscale);
                }

                1 => {
                    /* ----------
                     * ABS(var1) > ABS(var2)
                     * result = +(ABS(var1) - ABS(var2))
                     * ----------
                     */
                    sub_abs_sb(var1, var2, result, sbuf, slen);
                    (*result).sign = NUMERIC_POS;
                }

                -1 => {
                    /* ----------
                     * ABS(var1) < ABS(var2)
                     * result = -(ABS(var2) - ABS(var1))
                     * ----------
                     */
                    sub_abs_sb(var2, var1, result, sbuf, slen);
                    (*result).sign = NUMERIC_NEG;
                }

                /* the C's switch has no other case */
                _ => {}
            }
        }
    } else {
        if (*var2).sign == NUMERIC_NEG {
            /* ----------
             * Both are negative
             * Must compare absolute values
             * ----------
             */
            match cmp_abs(var1, var2) {
                0 => {
                    /* ----------
                     * ABS(var1) == ABS(var2)
                     * result = ZERO
                     * ----------
                     */
                    zero_var(result);
                    (*result).dscale = Max((*var1).dscale, (*var2).dscale);
                }

                1 => {
                    /* ----------
                     * ABS(var1) > ABS(var2)
                     * result = -(ABS(var1) - ABS(var2))
                     * ----------
                     */
                    sub_abs_sb(var1, var2, result, sbuf, slen);
                    (*result).sign = NUMERIC_NEG;
                }

                -1 => {
                    /* ----------
                     * ABS(var1) < ABS(var2)
                     * result = +(ABS(var2) - ABS(var1))
                     * ----------
                     */
                    sub_abs_sb(var2, var1, result, sbuf, slen);
                    (*result).sign = NUMERIC_POS;
                }

                /* the C's switch has no other case */
                _ => {}
            }
        } else {
            /* ----------
             * var1 is negative, var2 is positive
             * result = -(ABS(var1) + ABS(var2))
             * ----------
             */
            add_abs_sb(var1, var2, result, sbuf, slen);
            (*result).sign = NUMERIC_NEG;
        }
    }
}

/*
 * mul_var() -
 *
 *	Multiplication on variable level. Product of var1 * var2 is stored
 *	in result.  Result is rounded to no more than rscale fractional digits.
 */
#[allow(clippy::manual_swap)] /* the C swaps var1 and var2 by hand */
unsafe fn mul_var(
    mut var1: *const NumericVar,
    mut var2: *const NumericVar,
    result: *mut NumericVar,
    rscale: c_int,
) {
    let mut res_ndigits: c_int;
    let mut res_ndigitpairs: c_int;
    let res_sign: c_int;
    let res_weight: c_int;
    let pair_offset: c_int;
    let maxdigits: c_int;
    let maxdigitpairs: c_int;
    let dig: *mut uint64;
    let mut dig_i1_off: *mut uint64;
    let mut maxdig: uint64;
    let mut carry: uint64;
    let mut newdig: uint64;
    let var1ndigits: c_int;
    let var2ndigits: c_int;
    let mut var1ndigitpairs: c_int;
    let mut var2ndigitpairs: c_int;
    let var1digits: *mut NumericDigit;
    let var2digits: *mut NumericDigit;
    let mut var1digitpair: uint32;
    let var2digitpairs: *mut uint32;
    let res_digits: *mut NumericDigit;
    let mut i: c_int;
    let mut i1: c_int;
    let mut i2: c_int;
    let mut i2limit: c_int;

    /*
     * Arrange for var1 to be the shorter of the two numbers.  This improves
     * performance because the inner multiplication loop is much simpler than
     * the outer loop, so it's better to have a smaller number of iterations
     * of the outer loop.  This also reduces the number of times that the
     * accumulator array needs to be normalized.
     */
    if (*var1).ndigits > (*var2).ndigits {
        let tmp: *const NumericVar = var1;

        var1 = var2;
        var2 = tmp;
    }

    /* copy these values into local vars for speed in inner loop */
    var1ndigits = (*var1).ndigits;
    var2ndigits = (*var2).ndigits;
    var1digits = (*var1).digits;
    var2digits = (*var2).digits;

    if var1ndigits == 0 {
        /* one or both inputs is zero; so is result */
        zero_var(result);
        (*result).dscale = rscale;
        return;
    }

    /*
     * If var1 has 1-6 digits and the exact result was requested, delegate to
     * mul_var_short() which uses a faster direct multiplication algorithm.
     */
    if var1ndigits <= 6 && rscale == (*var1).dscale.wrapping_add((*var2).dscale) {
        mul_var_short(var1, var2, result);
        return;
    }

    /* Determine result sign */
    if (*var1).sign == (*var2).sign {
        res_sign = NUMERIC_POS;
    } else {
        res_sign = NUMERIC_NEG;
    }

    /*
     * Determine the number of result digits to compute and the (maximum
     * possible) result weight.  If the exact result would have more than
     * rscale fractional digits, truncate the computation with
     * MUL_GUARD_DIGITS guard digits, i.e., ignore input digits that would
     * only contribute to the right of that.  (This will give the exact
     * rounded-to-rscale answer unless carries out of the ignored positions
     * would have propagated through more than MUL_GUARD_DIGITS digits.)
     *
     * Note: an exact computation could not produce more than var1ndigits +
     * var2ndigits digits, but we allocate at least one extra output digit in
     * case rscale-driven rounding produces a carry out of the highest exact
     * digit.
     *
     * The computation itself is done using base-NBASE^2 arithmetic, so we
     * actually process the input digits in pairs, producing a base-NBASE^2
     * intermediate result.  This significantly improves performance, since
     * schoolbook multiplication is O(N^2) in the number of input digits, and
     * working in base NBASE^2 effectively halves "N".
     *
     * Note: in a truncated computation, we must compute at least one extra
     * output digit to ensure that all the guard digits are fully computed.
     */
    /* digit pairs in each input */
    var1ndigitpairs = (var1ndigits + 1) / 2;
    var2ndigitpairs = (var2ndigits + 1) / 2;

    /* digits in exact result */
    res_ndigits = var1ndigits + var2ndigits;

    /* digit pairs in exact result with at least one extra output digit */
    res_ndigitpairs = res_ndigits / 2 + 1;

    /* pair offset to align result to end of dig[] */
    pair_offset = res_ndigitpairs - var1ndigitpairs - var2ndigitpairs + 1;

    /* maximum possible result weight (odd-length inputs shifted up below) */
    res_weight = (*var1)
        .weight
        .wrapping_add((*var2).weight)
        .wrapping_add(1)
        .wrapping_add(2 * res_ndigitpairs)
        .wrapping_sub(res_ndigits)
        .wrapping_sub(var1ndigits & 1)
        .wrapping_sub(var2ndigits & 1);

    /* rscale-based truncation with at least one extra output digit */
    maxdigits = res_weight
        .wrapping_add(1)
        .wrapping_add(rscale.wrapping_add(DEC_DIGITS).wrapping_sub(1) / DEC_DIGITS)
        .wrapping_add(MUL_GUARD_DIGITS);
    maxdigitpairs = maxdigits / 2 + 1;

    res_ndigitpairs = Min(res_ndigitpairs, maxdigitpairs);
    res_ndigits = 2 * res_ndigitpairs;

    /*
     * In the computation below, digit pair i1 of var1 and digit pair i2 of
     * var2 are multiplied and added to digit i1+i2+pair_offset of dig[]. Thus
     * input digit pairs with index >= res_ndigitpairs - pair_offset don't
     * contribute to the result, and can be ignored.
     */
    if res_ndigitpairs <= pair_offset {
        /* All input digits will be ignored; so result is zero */
        zero_var(result);
        (*result).dscale = rscale;
        return;
    }
    var1ndigitpairs = Min(var1ndigitpairs, res_ndigitpairs - pair_offset);
    var2ndigitpairs = Min(var2ndigitpairs, res_ndigitpairs - pair_offset);

    /*
     * We do the arithmetic in an array "dig[]" of unsigned 64-bit integers.
     * Since PG_UINT64_MAX is much larger than NBASE^4, this gives us a lot of
     * headroom to avoid normalizing carries immediately.
     *
     * maxdig tracks the maximum possible value of any dig[] entry; when this
     * threatens to exceed PG_UINT64_MAX, we take the time to propagate
     * carries.  Furthermore, we need to ensure that overflow doesn't occur
     * during the carry propagation passes either.  The carry values could be
     * as much as PG_UINT64_MAX / NBASE^2, so really we must normalize when
     * digits threaten to exceed PG_UINT64_MAX - PG_UINT64_MAX / NBASE^2.
     *
     * To avoid overflow in maxdig itself, it actually represents the maximum
     * possible value divided by NBASE^2-1, i.e., at the top of the loop it is
     * known that no dig[] entry exceeds maxdig * (NBASE^2-1).
     *
     * The conversion of var1 to base NBASE^2 is done on the fly, as each new
     * digit is required.  The digits of var2 are converted upfront, and
     * stored at the end of dig[].  To avoid loss of precision, the input
     * digits are aligned with the start of digit pair array, effectively
     * shifting them up (multiplying by NBASE) if the inputs have an odd
     * number of NBASE digits.
     */
    /* each int is converted to size_t */
    dig = palloc(
        (res_ndigitpairs as Size)
            .wrapping_mul(size_of::<uint64>())
            .wrapping_add((var2ndigitpairs as Size).wrapping_mul(size_of::<uint32>())),
    ) as *mut uint64;

    /* convert var2 to base NBASE^2, shifting up if its length is odd */
    var2digitpairs = dig.offset(res_ndigitpairs as isize) as *mut uint32;

    /*
     * The digit pairs are computed in int (the digits are promoted) and
     * converted to uint32.
     */
    i2 = 0;
    while i2 < var2ndigitpairs - 1 {
        *var2digitpairs.offset(i2 as isize) =
            (*var2digits.offset((2 * i2) as isize) as c_int * NBASE
                + *var2digits.offset((2 * i2 + 1) as isize) as c_int) as uint32;
        i2 += 1;
    }

    if 2 * i2 + 1 < var2ndigits {
        *var2digitpairs.offset(i2 as isize) =
            (*var2digits.offset((2 * i2) as isize) as c_int * NBASE
                + *var2digits.offset((2 * i2 + 1) as isize) as c_int) as uint32;
    } else {
        *var2digitpairs.offset(i2 as isize) =
            (*var2digits.offset((2 * i2) as isize) as c_int * NBASE) as uint32;
    }

    /*
     * Start by multiplying var2 by the least significant contributing digit
     * pair from var1, storing the results at the end of dig[], and filling
     * the leading digits with zeros.
     *
     * The loop here is the same as the inner loop below, except that we set
     * the results in dig[], rather than adding to them.  This is the
     * performance bottleneck for multiplication, so we want to keep it simple
     * enough so that it can be auto-vectorized.  Accordingly, process the
     * digits left-to-right even though schoolbook multiplication would
     * suggest right-to-left.  Since we aren't propagating carries in this
     * loop, the order does not matter.
     */
    i1 = var1ndigitpairs - 1;
    if 2 * i1 + 1 < var1ndigits {
        var1digitpair = (*var1digits.offset((2 * i1) as isize) as c_int * NBASE
            + *var1digits.offset((2 * i1 + 1) as isize) as c_int) as uint32;
    } else {
        var1digitpair = (*var1digits.offset((2 * i1) as isize) as c_int * NBASE) as uint32;
    }
    maxdig = var1digitpair as uint64;

    i2limit = Min(var2ndigitpairs, res_ndigitpairs - i1 - pair_offset);
    dig_i1_off = dig.offset((i1 + pair_offset) as isize);

    /* int * size_t, in size_t */
    memset(
        dig as *mut c_void,
        0,
        ((i1 + pair_offset) as Size).wrapping_mul(size_of::<uint64>()),
    );
    i2 = 0;
    while i2 < i2limit {
        /* uint64 * uint32, in uint64 */
        *dig_i1_off.offset(i2 as isize) =
            (var1digitpair as uint64).wrapping_mul(*var2digitpairs.offset(i2 as isize) as uint64);
        i2 += 1;
    }

    /*
     * Next, multiply var2 by the remaining digit pairs from var1, adding the
     * results to dig[] at the appropriate offsets, and normalizing whenever
     * there is a risk of any dig[] entry overflowing.
     */
    i1 -= 1;
    while i1 >= 0 {
        var1digitpair = (*var1digits.offset((2 * i1) as isize) as c_int * NBASE
            + *var1digits.offset((2 * i1 + 1) as isize) as c_int) as uint32;
        if var1digitpair == 0 {
            i1 -= 1;
            continue;
        }

        /* Time to normalize? */
        maxdig = maxdig.wrapping_add(var1digitpair as uint64);
        /* the int constants are converted to uint64 */
        if maxdig
            > (PG_UINT64_MAX - PG_UINT64_MAX / NBASE_SQR as uint64) / (NBASE_SQR - 1) as uint64
        {
            /* Yes, do it (to base NBASE^2) */
            carry = 0;
            i = res_ndigitpairs - 1;
            while i >= 0 {
                newdig = (*dig.offset(i as isize)).wrapping_add(carry);
                if newdig >= NBASE_SQR as uint64 {
                    carry = newdig / NBASE_SQR as uint64;
                    newdig = newdig.wrapping_sub(carry.wrapping_mul(NBASE_SQR as uint64));
                } else {
                    carry = 0;
                }
                *dig.offset(i as isize) = newdig;
                i -= 1;
            }
            Assert!(carry == 0);
            /* Reset maxdig to indicate new worst-case */
            maxdig = 1 + var1digitpair as uint64;
        }

        /* Multiply and add */
        i2limit = Min(var2ndigitpairs, res_ndigitpairs - i1 - pair_offset);
        dig_i1_off = dig.offset((i1 + pair_offset) as isize);

        i2 = 0;
        while i2 < i2limit {
            /* uint64 * uint32, in uint64 */
            *dig_i1_off.offset(i2 as isize) = (*dig_i1_off.offset(i2 as isize)).wrapping_add(
                (var1digitpair as uint64)
                    .wrapping_mul(*var2digitpairs.offset(i2 as isize) as uint64),
            );
            i2 += 1;
        }
        i1 -= 1;
    }

    /*
     * Now we do a final carry propagation pass to normalize back to base
     * NBASE^2, and construct the base-NBASE result digits.  Note that this is
     * still done at full precision w/guard digits.
     */
    alloc_var(result, res_ndigits);
    res_digits = (*result).digits;
    carry = 0;
    i = res_ndigitpairs - 1;
    while i >= 0 {
        newdig = (*dig.offset(i as isize)).wrapping_add(carry);
        if newdig >= NBASE_SQR as uint64 {
            carry = newdig / NBASE_SQR as uint64;
            newdig = newdig.wrapping_sub(carry.wrapping_mul(NBASE_SQR as uint64));
        } else {
            carry = 0;
        }
        /* (uint32) newdig, then the int NBASE is converted to unsigned */
        *res_digits.offset((2 * i + 1) as isize) =
            ((newdig as uint32) % NBASE as uint32) as NumericDigit;
        *res_digits.offset((2 * i) as isize) =
            ((newdig as uint32) / NBASE as uint32) as NumericDigit;
        i -= 1;
    }
    Assert!(carry == 0);

    pfree(dig as *mut c_void);

    /*
     * Finally, round the result to the requested precision.
     */
    (*result).weight = res_weight;
    (*result).sign = res_sign;

    /* Round to target rscale (and set result->dscale) */
    round_var(result, rscale);

    /* Strip leading and trailing zeroes */
    strip_var(result);
}

/*
 * mul_var_short() -
 *
 *	Special-case multiplication function used when var1 has 1-6 digits, var2
 *	has at least as many digits as var1, and the exact product var1 * var2 is
 *	requested.
 */
/* PERF: the body of mul_var_short() is mul_var_short_sb(), with no scratch buffer. */
unsafe fn mul_var_short(var1: *const NumericVar, var2: *const NumericVar, result: *mut NumericVar) {
    mul_var_short_sb(var1, var2, result, null_mut(), 0)
}

/*
 * PERF: mul_var_short() with an optional scratch digit buffer, see
 * scratch_digitbuf_alloc().
 */
unsafe fn mul_var_short_sb(
    var1: *const NumericVar,
    var2: *const NumericVar,
    result: *mut NumericVar,
    sbuf: *mut NumericDigit,
    slen: c_int,
) {
    let var1ndigits: c_int = (*var1).ndigits;
    let var2ndigits: c_int = (*var2).ndigits;
    let var1digits: *mut NumericDigit = (*var1).digits;
    let var2digits: *mut NumericDigit = (*var2).digits;
    let res_sign: c_int;
    let res_weight: c_int;
    let res_ndigits: c_int;
    let res_buf: *mut NumericDigit;
    let res_digits: *mut NumericDigit;
    let mut carry: uint32 = 0;
    let mut term: uint32;

    /* Check preconditions */
    Assert!(var1ndigits >= 1);
    Assert!(var1ndigits <= 6);
    Assert!(var2ndigits >= var1ndigits);

    /*
     * Determine the result sign, weight, and number of digits to calculate.
     * The weight figured here is correct if the product has no leading zero
     * digits; otherwise strip_var() will fix things up.  Note that, unlike
     * mul_var(), we do not need to allocate an extra output digit, because we
     * are not rounding here.
     */
    if (*var1).sign == (*var2).sign {
        res_sign = NUMERIC_POS;
    } else {
        res_sign = NUMERIC_NEG;
    }
    res_weight = (*var1).weight.wrapping_add((*var2).weight).wrapping_add(1);
    res_ndigits = var1ndigits + var2ndigits;

    /* Allocate result digit array */
    res_buf = scratch_digitbuf_alloc(res_ndigits + 1, sbuf, slen);
    *res_buf.add(0) = 0; /* spare digit for later rounding */
    res_digits = res_buf.add(1);

    /*
     * Compute the result digits in reverse, in one pass, propagating the
     * carry up as we go.  The i'th result digit consists of the sum of the
     * products var1digits[i1] * var2digits[i2] for which i = i1 + i2 + 1.
     */
    /*
     * #define PRODSUM1(v1,i1,v2,i2) ((v1)[(i1)] * (v2)[(i2)])
     * #define PRODSUM2(v1,i1,v2,i2) (PRODSUM1(v1,i1,v2,i2) + (v1)[(i1)+1] * (v2)[(i2)-1])
     * #define PRODSUM3(v1,i1,v2,i2) (PRODSUM2(v1,i1,v2,i2) + (v1)[(i1)+2] * (v2)[(i2)-2])
     * #define PRODSUM4(v1,i1,v2,i2) (PRODSUM3(v1,i1,v2,i2) + (v1)[(i1)+3] * (v2)[(i2)-3])
     * #define PRODSUM5(v1,i1,v2,i2) (PRODSUM4(v1,i1,v2,i2) + (v1)[(i1)+4] * (v2)[(i2)-4])
     * #define PRODSUM6(v1,i1,v2,i2) (PRODSUM5(v1,i1,v2,i2) + (v1)[(i1)+5] * (v2)[(i2)-5])
     *
     * The digits are promoted to int, and the sums of products are ints
     * (wrapping, under -fwrapv, if the digits are out of range).
     */
    #[inline(always)]
    unsafe fn PRODSUM1(
        v1: *const NumericDigit,
        i1: c_int,
        v2: *const NumericDigit,
        i2: c_int,
    ) -> c_int {
        (*v1.offset(i1 as isize) as c_int).wrapping_mul(*v2.offset(i2 as isize) as c_int)
    }
    #[inline(always)]
    unsafe fn PRODSUM2(
        v1: *const NumericDigit,
        i1: c_int,
        v2: *const NumericDigit,
        i2: c_int,
    ) -> c_int {
        PRODSUM1(v1, i1, v2, i2).wrapping_add(
            (*v1.offset((i1 + 1) as isize) as c_int)
                .wrapping_mul(*v2.offset((i2 - 1) as isize) as c_int),
        )
    }
    #[inline(always)]
    unsafe fn PRODSUM3(
        v1: *const NumericDigit,
        i1: c_int,
        v2: *const NumericDigit,
        i2: c_int,
    ) -> c_int {
        PRODSUM2(v1, i1, v2, i2).wrapping_add(
            (*v1.offset((i1 + 2) as isize) as c_int)
                .wrapping_mul(*v2.offset((i2 - 2) as isize) as c_int),
        )
    }
    #[inline(always)]
    unsafe fn PRODSUM4(
        v1: *const NumericDigit,
        i1: c_int,
        v2: *const NumericDigit,
        i2: c_int,
    ) -> c_int {
        PRODSUM3(v1, i1, v2, i2).wrapping_add(
            (*v1.offset((i1 + 3) as isize) as c_int)
                .wrapping_mul(*v2.offset((i2 - 3) as isize) as c_int),
        )
    }
    #[inline(always)]
    unsafe fn PRODSUM5(
        v1: *const NumericDigit,
        i1: c_int,
        v2: *const NumericDigit,
        i2: c_int,
    ) -> c_int {
        PRODSUM4(v1, i1, v2, i2).wrapping_add(
            (*v1.offset((i1 + 4) as isize) as c_int)
                .wrapping_mul(*v2.offset((i2 - 4) as isize) as c_int),
        )
    }
    #[inline(always)]
    unsafe fn PRODSUM6(
        v1: *const NumericDigit,
        i1: c_int,
        v2: *const NumericDigit,
        i2: c_int,
    ) -> c_int {
        PRODSUM5(v1, i1, v2, i2).wrapping_add(
            (*v1.offset((i1 + 5) as isize) as c_int)
                .wrapping_mul(*v2.offset((i2 - 5) as isize) as c_int),
        )
    }

    /*
     * In each "term = PRODSUMn(...) + carry" the int sum is converted to
     * uint32 and added in uint32; "% NBASE" and "/ NBASE" convert NBASE to
     * unsigned.
     */
    match var1ndigits {
        1 => {
            /* ---------
             * 1-digit case:
             *		var1ndigits = 1
             *		var2ndigits >= 1
             *		res_ndigits = var2ndigits + 1
             * ----------
             */
            let mut i: c_int = var2ndigits - 1;
            while i >= 0 {
                term = (PRODSUM1(var1digits, 0, var2digits, i) as uint32).wrapping_add(carry);
                *res_digits.offset((i + 1) as isize) = (term % NBASE as uint32) as NumericDigit;
                carry = term / NBASE as uint32;
                i -= 1;
            }
            *res_digits.add(0) = carry as NumericDigit;
        }

        2 => {
            /* ---------
             * 2-digit case:
             *		var1ndigits = 2
             *		var2ndigits >= 2
             *		res_ndigits = var2ndigits + 2
             * ----------
             */
            /* last result digit and carry */
            term = PRODSUM1(var1digits, 1, var2digits, var2ndigits - 1) as uint32;
            *res_digits.offset((res_ndigits - 1) as isize) =
                (term % NBASE as uint32) as NumericDigit;
            carry = term / NBASE as uint32;

            /* remaining digits, except for the first two */
            let mut i: c_int = var2ndigits - 1;
            while i >= 1 {
                term = (PRODSUM2(var1digits, 0, var2digits, i) as uint32).wrapping_add(carry);
                *res_digits.offset((i + 1) as isize) = (term % NBASE as uint32) as NumericDigit;
                carry = term / NBASE as uint32;
                i -= 1;
            }
        }

        3 => {
            /* ---------
             * 3-digit case:
             *		var1ndigits = 3
             *		var2ndigits >= 3
             *		res_ndigits = var2ndigits + 3
             * ----------
             */
            /* last two result digits */
            term = PRODSUM1(var1digits, 2, var2digits, var2ndigits - 1) as uint32;
            *res_digits.offset((res_ndigits - 1) as isize) =
                (term % NBASE as uint32) as NumericDigit;
            carry = term / NBASE as uint32;

            term = (PRODSUM2(var1digits, 1, var2digits, var2ndigits - 1) as uint32)
                .wrapping_add(carry);
            *res_digits.offset((res_ndigits - 2) as isize) =
                (term % NBASE as uint32) as NumericDigit;
            carry = term / NBASE as uint32;

            /* remaining digits, except for the first three */
            let mut i: c_int = var2ndigits - 1;
            while i >= 2 {
                term = (PRODSUM3(var1digits, 0, var2digits, i) as uint32).wrapping_add(carry);
                *res_digits.offset((i + 1) as isize) = (term % NBASE as uint32) as NumericDigit;
                carry = term / NBASE as uint32;
                i -= 1;
            }
        }

        4 => {
            /* ---------
             * 4-digit case:
             *		var1ndigits = 4
             *		var2ndigits >= 4
             *		res_ndigits = var2ndigits + 4
             * ----------
             */
            /* last three result digits */
            term = PRODSUM1(var1digits, 3, var2digits, var2ndigits - 1) as uint32;
            *res_digits.offset((res_ndigits - 1) as isize) =
                (term % NBASE as uint32) as NumericDigit;
            carry = term / NBASE as uint32;

            term = (PRODSUM2(var1digits, 2, var2digits, var2ndigits - 1) as uint32)
                .wrapping_add(carry);
            *res_digits.offset((res_ndigits - 2) as isize) =
                (term % NBASE as uint32) as NumericDigit;
            carry = term / NBASE as uint32;

            term = (PRODSUM3(var1digits, 1, var2digits, var2ndigits - 1) as uint32)
                .wrapping_add(carry);
            *res_digits.offset((res_ndigits - 3) as isize) =
                (term % NBASE as uint32) as NumericDigit;
            carry = term / NBASE as uint32;

            /* remaining digits, except for the first four */
            let mut i: c_int = var2ndigits - 1;
            while i >= 3 {
                term = (PRODSUM4(var1digits, 0, var2digits, i) as uint32).wrapping_add(carry);
                *res_digits.offset((i + 1) as isize) = (term % NBASE as uint32) as NumericDigit;
                carry = term / NBASE as uint32;
                i -= 1;
            }
        }

        5 => {
            /* ---------
             * 5-digit case:
             *		var1ndigits = 5
             *		var2ndigits >= 5
             *		res_ndigits = var2ndigits + 5
             * ----------
             */
            /* last four result digits */
            term = PRODSUM1(var1digits, 4, var2digits, var2ndigits - 1) as uint32;
            *res_digits.offset((res_ndigits - 1) as isize) =
                (term % NBASE as uint32) as NumericDigit;
            carry = term / NBASE as uint32;

            term = (PRODSUM2(var1digits, 3, var2digits, var2ndigits - 1) as uint32)
                .wrapping_add(carry);
            *res_digits.offset((res_ndigits - 2) as isize) =
                (term % NBASE as uint32) as NumericDigit;
            carry = term / NBASE as uint32;

            term = (PRODSUM3(var1digits, 2, var2digits, var2ndigits - 1) as uint32)
                .wrapping_add(carry);
            *res_digits.offset((res_ndigits - 3) as isize) =
                (term % NBASE as uint32) as NumericDigit;
            carry = term / NBASE as uint32;

            term = (PRODSUM4(var1digits, 1, var2digits, var2ndigits - 1) as uint32)
                .wrapping_add(carry);
            *res_digits.offset((res_ndigits - 4) as isize) =
                (term % NBASE as uint32) as NumericDigit;
            carry = term / NBASE as uint32;

            /* remaining digits, except for the first five */
            let mut i: c_int = var2ndigits - 1;
            while i >= 4 {
                term = (PRODSUM5(var1digits, 0, var2digits, i) as uint32).wrapping_add(carry);
                *res_digits.offset((i + 1) as isize) = (term % NBASE as uint32) as NumericDigit;
                carry = term / NBASE as uint32;
                i -= 1;
            }
        }

        6 => {
            /* ---------
             * 6-digit case:
             *		var1ndigits = 6
             *		var2ndigits >= 6
             *		res_ndigits = var2ndigits + 6
             * ----------
             */
            /* last five result digits */
            term = PRODSUM1(var1digits, 5, var2digits, var2ndigits - 1) as uint32;
            *res_digits.offset((res_ndigits - 1) as isize) =
                (term % NBASE as uint32) as NumericDigit;
            carry = term / NBASE as uint32;

            term = (PRODSUM2(var1digits, 4, var2digits, var2ndigits - 1) as uint32)
                .wrapping_add(carry);
            *res_digits.offset((res_ndigits - 2) as isize) =
                (term % NBASE as uint32) as NumericDigit;
            carry = term / NBASE as uint32;

            term = (PRODSUM3(var1digits, 3, var2digits, var2ndigits - 1) as uint32)
                .wrapping_add(carry);
            *res_digits.offset((res_ndigits - 3) as isize) =
                (term % NBASE as uint32) as NumericDigit;
            carry = term / NBASE as uint32;

            term = (PRODSUM4(var1digits, 2, var2digits, var2ndigits - 1) as uint32)
                .wrapping_add(carry);
            *res_digits.offset((res_ndigits - 4) as isize) =
                (term % NBASE as uint32) as NumericDigit;
            carry = term / NBASE as uint32;

            term = (PRODSUM5(var1digits, 1, var2digits, var2ndigits - 1) as uint32)
                .wrapping_add(carry);
            *res_digits.offset((res_ndigits - 5) as isize) =
                (term % NBASE as uint32) as NumericDigit;
            carry = term / NBASE as uint32;

            /* remaining digits, except for the first six */
            let mut i: c_int = var2ndigits - 1;
            while i >= 5 {
                term = (PRODSUM6(var1digits, 0, var2digits, i) as uint32).wrapping_add(carry);
                *res_digits.offset((i + 1) as isize) = (term % NBASE as uint32) as NumericDigit;
                carry = term / NBASE as uint32;
                i -= 1;
            }
        }

        /* the C's switch has no other case */
        _ => {}
    }

    /*
     * Finally, for var1ndigits > 1, compute the remaining var1ndigits most
     * significant result digits.
     */
    /*
     * Each case of the C's switch falls through (pg_fallthrough) to the next,
     * down to case 2; here each arm repeats the code of the cases below it.
     */
    match var1ndigits {
        6 => {
            term = (PRODSUM5(var1digits, 0, var2digits, 4) as uint32).wrapping_add(carry);
            *res_digits.add(5) = (term % NBASE as uint32) as NumericDigit;
            carry = term / NBASE as uint32;
            /* pg_fallthrough; */
            term = (PRODSUM4(var1digits, 0, var2digits, 3) as uint32).wrapping_add(carry);
            *res_digits.add(4) = (term % NBASE as uint32) as NumericDigit;
            carry = term / NBASE as uint32;
            /* pg_fallthrough; */
            term = (PRODSUM3(var1digits, 0, var2digits, 2) as uint32).wrapping_add(carry);
            *res_digits.add(3) = (term % NBASE as uint32) as NumericDigit;
            carry = term / NBASE as uint32;
            /* pg_fallthrough; */
            term = (PRODSUM2(var1digits, 0, var2digits, 1) as uint32).wrapping_add(carry);
            *res_digits.add(2) = (term % NBASE as uint32) as NumericDigit;
            carry = term / NBASE as uint32;
            /* pg_fallthrough; */
            term = (PRODSUM1(var1digits, 0, var2digits, 0) as uint32).wrapping_add(carry);
            *res_digits.add(1) = (term % NBASE as uint32) as NumericDigit;
            *res_digits.add(0) = (term / NBASE as uint32) as NumericDigit;
        }
        5 => {
            term = (PRODSUM4(var1digits, 0, var2digits, 3) as uint32).wrapping_add(carry);
            *res_digits.add(4) = (term % NBASE as uint32) as NumericDigit;
            carry = term / NBASE as uint32;
            /* pg_fallthrough; */
            term = (PRODSUM3(var1digits, 0, var2digits, 2) as uint32).wrapping_add(carry);
            *res_digits.add(3) = (term % NBASE as uint32) as NumericDigit;
            carry = term / NBASE as uint32;
            /* pg_fallthrough; */
            term = (PRODSUM2(var1digits, 0, var2digits, 1) as uint32).wrapping_add(carry);
            *res_digits.add(2) = (term % NBASE as uint32) as NumericDigit;
            carry = term / NBASE as uint32;
            /* pg_fallthrough; */
            term = (PRODSUM1(var1digits, 0, var2digits, 0) as uint32).wrapping_add(carry);
            *res_digits.add(1) = (term % NBASE as uint32) as NumericDigit;
            *res_digits.add(0) = (term / NBASE as uint32) as NumericDigit;
        }
        4 => {
            term = (PRODSUM3(var1digits, 0, var2digits, 2) as uint32).wrapping_add(carry);
            *res_digits.add(3) = (term % NBASE as uint32) as NumericDigit;
            carry = term / NBASE as uint32;
            /* pg_fallthrough; */
            term = (PRODSUM2(var1digits, 0, var2digits, 1) as uint32).wrapping_add(carry);
            *res_digits.add(2) = (term % NBASE as uint32) as NumericDigit;
            carry = term / NBASE as uint32;
            /* pg_fallthrough; */
            term = (PRODSUM1(var1digits, 0, var2digits, 0) as uint32).wrapping_add(carry);
            *res_digits.add(1) = (term % NBASE as uint32) as NumericDigit;
            *res_digits.add(0) = (term / NBASE as uint32) as NumericDigit;
        }
        3 => {
            term = (PRODSUM2(var1digits, 0, var2digits, 1) as uint32).wrapping_add(carry);
            *res_digits.add(2) = (term % NBASE as uint32) as NumericDigit;
            carry = term / NBASE as uint32;
            /* pg_fallthrough; */
            term = (PRODSUM1(var1digits, 0, var2digits, 0) as uint32).wrapping_add(carry);
            *res_digits.add(1) = (term % NBASE as uint32) as NumericDigit;
            *res_digits.add(0) = (term / NBASE as uint32) as NumericDigit;
        }
        2 => {
            term = (PRODSUM1(var1digits, 0, var2digits, 0) as uint32).wrapping_add(carry);
            *res_digits.add(1) = (term % NBASE as uint32) as NumericDigit;
            *res_digits.add(0) = (term / NBASE as uint32) as NumericDigit;
        }
        /* the C's switch has no other case */
        _ => {}
    }

    /* Store the product in result */
    digitbuf_free((*result).buf);
    (*result).ndigits = res_ndigits;
    (*result).buf = scratch_buf_owner(res_buf, sbuf);
    (*result).digits = res_digits;
    (*result).weight = res_weight;
    (*result).sign = res_sign;
    (*result).dscale = (*var1).dscale.wrapping_add((*var2).dscale);

    /* Strip leading and trailing zeroes */
    strip_var(result);
}

/*
 * div_var() -
 *
 *	Compute the quotient var1 / var2 to rscale fractional digits.
 *
 *	If "round" is true, the result is rounded at the rscale'th digit; if
 *	false, it is truncated (towards zero) at that digit.
 *
 *	If "exact" is true, the exact result is computed to the specified rscale;
 *	if false, successive quotient digits are approximated up to rscale plus
 *	DIV_GUARD_DIGITS extra digits, ignoring all contributions from digits to
 *	the right of that, before rounding or truncating to the specified rscale.
 *	This can be significantly faster, and usually gives the same result as the
 *	exact computation, but it may occasionally be off by one in the final
 *	digit, if contributions from the ignored digits would have propagated
 *	through the guard digits.  This is good enough for the transcendental
 *	functions, where small errors are acceptable.
 */
unsafe fn div_var(
    var1: *const NumericVar,
    var2: *const NumericVar,
    result: *mut NumericVar,
    rscale: c_int,
    round: bool,
    mut exact: bool,
) {
    pg_func!(div_var);
    let var1ndigits: c_int = (*var1).ndigits;
    let var2ndigits: c_int = (*var2).ndigits;
    let res_sign: c_int;
    let res_weight: c_int;
    let mut res_ndigits: c_int;
    let mut var1ndigitpairs: c_int;
    let mut var2ndigitpairs: c_int;
    let res_ndigitpairs: c_int;
    let div_ndigitpairs: c_int;
    let dividend: *mut int64;
    let divisor: *mut int32;
    let mut fdivisor: c_double;
    let fdivisorinverse: c_double;
    let mut fdividend: c_double;
    let mut fquotient: c_double;
    let mut maxdiv: int64;
    let mut qi: c_int;
    let mut qdigit: int32;
    let mut carry: int64;
    let mut newdig: int64;
    let remainder: *mut int64;
    let res_digits: *mut NumericDigit;
    let mut i: c_int;

    /*
     * First of all division by zero check; we must not be handed an
     * unnormalized divisor.
     */
    if var2ndigits == 0 || *(*var2).digits.add(0) == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DIVISION_BY_ZERO),
            errmsg!("division by zero")
        );
    }

    /*
     * If the divisor has just one or two digits, delegate to div_var_int(),
     * which uses fast short division.
     *
     * Similarly, on platforms with 128-bit integer support, delegate to
     * div_var_int64() for divisors with three or four digits.
     */
    if var2ndigits <= 2 {
        let mut idivisor: c_int;
        let mut idivisor_weight: c_int;

        /* the digits are promoted to int */
        idivisor = *(*var2).digits.add(0) as c_int;
        idivisor_weight = (*var2).weight;
        if var2ndigits == 2 {
            idivisor = idivisor
                .wrapping_mul(NBASE)
                .wrapping_add(*(*var2).digits.add(1) as c_int);
            idivisor_weight = idivisor_weight.wrapping_sub(1);
        }
        if (*var2).sign == NUMERIC_NEG {
            idivisor = idivisor.wrapping_neg();
        }

        div_var_int(var1, idivisor, idivisor_weight, result, rscale, round);
        return;
    }
    /* #ifdef HAVE_INT128 (c.h defines it exactly when there is PG_INT128_TYPE) */
    #[cfg(PG_INT128_TYPE)]
    if var2ndigits <= 4 {
        let mut idivisor: int64;
        let mut idivisor_weight: c_int;

        /* the digits are converted to int64 */
        idivisor = *(*var2).digits.add(0) as int64;
        idivisor_weight = (*var2).weight;
        i = 1;
        while i < var2ndigits {
            /* the int NBASE is converted to int64 */
            idivisor = idivisor
                .wrapping_mul(NBASE as int64)
                .wrapping_add(*(*var2).digits.offset(i as isize) as int64);
            idivisor_weight = idivisor_weight.wrapping_sub(1);
            i += 1;
        }
        if (*var2).sign == NUMERIC_NEG {
            idivisor = idivisor.wrapping_neg();
        }

        div_var_int64(var1, idivisor, idivisor_weight, result, rscale, round);
        return;
    }
    /* #endif */

    /*
     * Otherwise, perform full long division.
     */

    /* Result zero check */
    if var1ndigits == 0 {
        zero_var(result);
        (*result).dscale = rscale;
        return;
    }

    /*
     * The approximate computation can be significantly faster than the exact
     * one, since the working dividend is var2ndigitpairs base-NBASE^2 digits
     * shorter below.  However, that comes with the tradeoff of computing
     * DIV_GUARD_DIGITS extra base-NBASE result digits.  Ignoring all other
     * overheads, that suggests that, in theory, the approximate computation
     * will only be faster than the exact one when var2ndigits is greater than
     * 2 * (DIV_GUARD_DIGITS + 1), independent of the size of var1.
     *
     * Thus, we're better off doing an exact computation when var2 is shorter
     * than this.  Empirically, it has been found that the exact threshold is
     * a little higher, due to other overheads in the outer division loop.
     */
    if var2ndigits <= 2 * (DIV_GUARD_DIGITS + 2) {
        exact = true;
    }

    /*
     * Determine the result sign, weight and number of digits to calculate.
     * The weight figured here is correct if the emitted quotient has no
     * leading zero digits; otherwise strip_var() will fix things up.
     */
    if (*var1).sign == (*var2).sign {
        res_sign = NUMERIC_POS;
    } else {
        res_sign = NUMERIC_NEG;
    }
    res_weight = (*var1).weight.wrapping_sub((*var2).weight).wrapping_add(1);
    /* The number of accurate result digits we need to produce: */
    res_ndigits = res_weight
        .wrapping_add(1)
        .wrapping_add(rscale.wrapping_add(DEC_DIGITS).wrapping_sub(1) / DEC_DIGITS);
    /* ... but always at least 1 */
    res_ndigits = Max(res_ndigits, 1);
    /* If rounding needed, figure one more digit to ensure correct result */
    if round {
        res_ndigits = res_ndigits.wrapping_add(1);
    }
    /* Add guard digits for roundoff error when producing approx result */
    if !exact {
        res_ndigits = res_ndigits.wrapping_add(DIV_GUARD_DIGITS);
    }

    /*
     * The computation itself is done using base-NBASE^2 arithmetic, so we
     * actually process the input digits in pairs, producing a base-NBASE^2
     * intermediate result.  This significantly improves performance, since
     * the computation is O(N^2) in the number of input digits, and working in
     * base NBASE^2 effectively halves "N".
     */
    var1ndigitpairs = (var1ndigits + 1) / 2;
    var2ndigitpairs = (var2ndigits + 1) / 2;
    res_ndigitpairs = res_ndigits.wrapping_add(1) / 2;
    res_ndigits = res_ndigitpairs.wrapping_mul(2);

    /*
     * We do the arithmetic in an array "dividend[]" of signed 64-bit
     * integers.  Since PG_INT64_MAX is much larger than NBASE^4, this gives
     * us a lot of headroom to avoid normalizing carries immediately.
     *
     * When performing an exact computation, the working dividend requires
     * res_ndigitpairs + var2ndigitpairs digits.  If var1 is larger than that,
     * the extra digits do not contribute to the result, and are ignored.
     *
     * When performing an approximate computation, the working dividend only
     * requires res_ndigitpairs digits (which includes the extra guard
     * digits).  All input digits beyond that are ignored.
     */
    if exact {
        div_ndigitpairs = res_ndigitpairs.wrapping_add(var2ndigitpairs);
        var1ndigitpairs = Min(var1ndigitpairs, div_ndigitpairs);
    } else {
        div_ndigitpairs = res_ndigitpairs;
        var1ndigitpairs = Min(var1ndigitpairs, div_ndigitpairs);
        var2ndigitpairs = Min(var2ndigitpairs, div_ndigitpairs);
    }

    /*
     * Allocate room for the working dividend (div_ndigitpairs 64-bit digits)
     * plus the divisor (var2ndigitpairs 32-bit base-NBASE^2 digits).
     *
     * For convenience, we allocate one extra dividend digit, which is set to
     * zero and not counted in div_ndigitpairs, so that the main loop below
     * can safely read and write the (qi+1)'th digit in the approximate case.
     */
    /* each int is converted to size_t */
    dividend = palloc(
        (div_ndigitpairs.wrapping_add(1) as Size)
            .wrapping_mul(size_of::<int64>())
            .wrapping_add((var2ndigitpairs as Size).wrapping_mul(size_of::<int32>())),
    ) as *mut int64;
    divisor = dividend.offset(div_ndigitpairs as isize + 1) as *mut int32;

    /*
     * load var1 into dividend[0 .. var1ndigitpairs-1], zeroing the rest
     *
     * The digit pairs are computed in int (the digits are promoted) and
     * converted to int64, or to int32 for the divisor.
     */
    i = 0;
    while i < var1ndigitpairs - 1 {
        *dividend.offset(i as isize) = (*(*var1).digits.offset((2 * i) as isize) as c_int * NBASE
            + *(*var1).digits.offset((2 * i + 1) as isize) as c_int)
            as int64;
        i += 1;
    }

    if 2 * i + 1 < var1ndigits {
        *dividend.offset(i as isize) = (*(*var1).digits.offset((2 * i) as isize) as c_int * NBASE
            + *(*var1).digits.offset((2 * i + 1) as isize) as c_int)
            as int64;
    } else {
        *dividend.offset(i as isize) =
            (*(*var1).digits.offset((2 * i) as isize) as c_int * NBASE) as int64;
    }

    /* int * size_t, in size_t */
    memset(
        dividend.offset(i as isize + 1) as *mut c_void,
        0,
        (div_ndigitpairs.wrapping_sub(i) as Size).wrapping_mul(size_of::<int64>()),
    );

    /* load var2 into divisor[0 .. var2ndigitpairs-1] */
    i = 0;
    while i < var2ndigitpairs - 1 {
        *divisor.offset(i as isize) = *(*var2).digits.offset((2 * i) as isize) as c_int * NBASE
            + *(*var2).digits.offset((2 * i + 1) as isize) as c_int;
        i += 1;
    }

    if 2 * i + 1 < var2ndigits {
        *divisor.offset(i as isize) = *(*var2).digits.offset((2 * i) as isize) as c_int * NBASE
            + *(*var2).digits.offset((2 * i + 1) as isize) as c_int;
    } else {
        *divisor.offset(i as isize) = *(*var2).digits.offset((2 * i) as isize) as c_int * NBASE;
    }

    /*
     * We estimate each quotient digit using floating-point arithmetic, taking
     * the first 2 base-NBASE^2 digits of the (current) dividend and divisor.
     * This must be float to avoid overflow.
     *
     * Since the floating-point dividend and divisor use 4 base-NBASE input
     * digits, they include roughly 40-53 bits of information from their
     * respective inputs (assuming NBASE is 10000), which fits well in IEEE
     * double-precision variables.  The relative error in the floating-point
     * quotient digit will then be less than around 2/NBASE^3, so the
     * estimated base-NBASE^2 quotient digit will typically be correct, and
     * should not be off by more than one from the correct value.
     */
    /* the int NBASE_SQR is converted to double */
    fdivisor = *divisor.add(0) as c_double * NBASE_SQR as c_double;
    if var2ndigitpairs > 1 {
        fdivisor += *divisor.add(1) as c_double;
    }
    fdivisorinverse = 1.0 / fdivisor;

    /*
     * maxdiv tracks the maximum possible absolute value of any dividend[]
     * entry; when this threatens to exceed PG_INT64_MAX, we take the time to
     * propagate carries.  Furthermore, we need to ensure that overflow
     * doesn't occur during the carry propagation passes either.  The carry
     * values may have an absolute value as high as PG_INT64_MAX/NBASE^2 + 1,
     * so really we must normalize when digits threaten to exceed PG_INT64_MAX
     * - PG_INT64_MAX/NBASE^2 - 1.
     *
     * To avoid overflow in maxdiv itself, it represents the max absolute
     * value divided by NBASE^2-1, i.e., at the top of the loop it is known
     * that no dividend[] entry has an absolute value exceeding maxdiv *
     * (NBASE^2-1).
     *
     * Actually, though, that holds good only for dividend[] entries after
     * dividend[qi]; the adjustment done at the bottom of the loop may cause
     * dividend[qi + 1] to exceed the maxdiv limit, so that dividend[qi] in
     * the next iteration is beyond the limit.  This does not cause problems,
     * as explained below.
     */
    maxdiv = 1;

    /*
     * The int64 arithmetic on the working dividend below is written wrapping,
     * as the C's is under -fwrapv: the comments explain why it does not
     * overflow, except in the one place that says it can.
     */

    /*
     * Outer loop computes next quotient digit, which goes in dividend[qi].
     */
    qi = 0;
    while qi < res_ndigitpairs {
        /* Approximate the current dividend value */
        fdividend = *dividend.offset(qi as isize) as c_double * NBASE_SQR as c_double;
        fdividend += *dividend.offset(qi as isize + 1) as c_double;

        /* Compute the (approximate) quotient digit */
        fquotient = fdividend * fdivisorinverse;
        /*
         * (int32) fquotient: the quotient digit is within about one of a
         * base-NBASE^2 digit (see above), well within int32
         */
        qdigit = if fquotient >= 0.0 {
            fquotient as int32
        } else {
            (fquotient as int32).wrapping_sub(1)
        }; /* truncate towards -infinity */

        if qdigit != 0 {
            /* Do we need to normalize now? */
            /* the int32 is converted to the int64 parameter */
            maxdiv = maxdiv.wrapping_add(i64abs(qdigit as int64));
            /* the int constants are converted to int64 */
            if maxdiv
                > (PG_INT64_MAX - PG_INT64_MAX / NBASE_SQR as int64 - 1) / (NBASE_SQR - 1) as int64
            {
                /*
                 * Yes, do it.  Note that if var2ndigitpairs is much smaller
                 * than div_ndigitpairs, we can save a significant amount of
                 * effort here by noting that we only need to normalise those
                 * dividend[] entries touched where prior iterations
                 * subtracted multiples of the divisor.
                 */
                carry = 0;
                i = Min(qi + var2ndigitpairs - 2, div_ndigitpairs - 1);
                while i > qi {
                    newdig = (*dividend.offset(i as isize)).wrapping_add(carry);
                    if newdig < 0 {
                        carry = (newdig.wrapping_neg().wrapping_sub(1) / NBASE_SQR as int64)
                            .wrapping_neg()
                            .wrapping_sub(1);
                        newdig = newdig.wrapping_sub(carry.wrapping_mul(NBASE_SQR as int64));
                    } else if newdig >= NBASE_SQR as int64 {
                        carry = newdig / NBASE_SQR as int64;
                        newdig = newdig.wrapping_sub(carry.wrapping_mul(NBASE_SQR as int64));
                    } else {
                        carry = 0;
                    }
                    *dividend.offset(i as isize) = newdig;
                    i -= 1;
                }
                *dividend.offset(qi as isize) = (*dividend.offset(qi as isize)).wrapping_add(carry);

                /*
                 * All the dividend[] digits except possibly dividend[qi] are
                 * now in the range 0..NBASE^2-1.  We do not need to consider
                 * dividend[qi] in the maxdiv value anymore, so we can reset
                 * maxdiv to 1.
                 */
                maxdiv = 1;

                /*
                 * Recompute the quotient digit since new info may have
                 * propagated into the top two dividend digits.
                 */
                fdividend = *dividend.offset(qi as isize) as c_double * NBASE_SQR as c_double;
                fdividend += *dividend.offset(qi as isize + 1) as c_double;
                fquotient = fdividend * fdivisorinverse;
                qdigit = if fquotient >= 0.0 {
                    fquotient as int32
                } else {
                    (fquotient as int32).wrapping_sub(1)
                }; /* truncate towards -infinity */

                maxdiv = maxdiv.wrapping_add(i64abs(qdigit as int64));
            }

            /*
             * Subtract off the appropriate multiple of the divisor.
             *
             * The digits beyond dividend[qi] cannot overflow, because we know
             * they will fall within the maxdiv limit.  As for dividend[qi]
             * itself, note that qdigit is approximately trunc(dividend[qi] /
             * divisor[0]), which would make the new value simply dividend[qi]
             * mod divisor[0].  The lower-order terms in qdigit can change
             * this result by not more than about twice PG_INT64_MAX/NBASE^2,
             * so overflow is impossible.
             *
             * This inner loop is the performance bottleneck for division, so
             * code it in the same way as the inner loop of mul_var() so that
             * it can be auto-vectorized.
             */
            if qdigit != 0 {
                let istop: c_int = Min(var2ndigitpairs, div_ndigitpairs - qi);
                let dividend_qi: *mut int64 = dividend.offset(qi as isize);

                i = 0;
                while i < istop {
                    /* int64 * int32, in int64 */
                    *dividend_qi.offset(i as isize) = (*dividend_qi.offset(i as isize))
                        .wrapping_sub(
                            (qdigit as int64).wrapping_mul(*divisor.offset(i as isize) as int64),
                        );
                    i += 1;
                }
            }
        }

        /*
         * The dividend digit we are about to replace might still be nonzero.
         * Fold it into the next digit position.
         *
         * There is no risk of overflow here, although proving that requires
         * some care.  Much as with the argument for dividend[qi] not
         * overflowing, if we consider the first two terms in the numerator
         * and denominator of qdigit, we can see that the final value of
         * dividend[qi + 1] will be approximately a remainder mod
         * (divisor[0]*NBASE^2 + divisor[1]).  Accounting for the lower-order
         * terms is a bit complicated but ends up adding not much more than
         * PG_INT64_MAX/NBASE^2 to the possible range.  Thus, dividend[qi + 1]
         * cannot overflow here, and in its role as dividend[qi] in the next
         * loop iteration, it can't be large enough to cause overflow in the
         * carry propagation step (if any), either.
         *
         * But having said that: dividend[qi] can be more than
         * PG_INT64_MAX/NBASE^2, as noted above, which means that the product
         * dividend[qi] * NBASE^2 *can* overflow.  When that happens, adding
         * it to dividend[qi + 1] will always cause a canceling overflow so
         * that the end result is correct.  We could avoid the intermediate
         * overflow by doing the multiplication and addition using unsigned
         * int64 arithmetic, which is modulo 2^64, but so far there appears no
         * need.
         */
        *dividend.offset(qi as isize + 1) = (*dividend.offset(qi as isize + 1))
            .wrapping_add((*dividend.offset(qi as isize)).wrapping_mul(NBASE_SQR as int64));

        *dividend.offset(qi as isize) = qdigit as int64;
        qi += 1;
    }

    /*
     * If an exact result was requested, use the remainder to correct the
     * approximate quotient.  The remainder is in dividend[], immediately
     * after the quotient digits.  Note, however, that although the remainder
     * starts at dividend[qi = res_ndigitpairs], the first digit is the result
     * of folding two remainder digits into one above, and the remainder
     * currently only occupies var2ndigitpairs - 1 digits (the last digit of
     * the working dividend was untouched by the computation above).  Thus we
     * expand the remainder down by one base-NBASE^2 digit when we normalize
     * it, so that it completely fills the last var2ndigitpairs digits of the
     * dividend array.
     */
    if exact {
        /* Normalize the remainder, expanding it down by one digit */
        remainder = dividend.offset(qi as isize);
        carry = 0;
        i = var2ndigitpairs - 2;
        while i >= 0 {
            newdig = (*remainder.offset(i as isize)).wrapping_add(carry);
            if newdig < 0 {
                carry = (newdig.wrapping_neg().wrapping_sub(1) / NBASE_SQR as int64)
                    .wrapping_neg()
                    .wrapping_sub(1);
                newdig = newdig.wrapping_sub(carry.wrapping_mul(NBASE_SQR as int64));
            } else if newdig >= NBASE_SQR as int64 {
                carry = newdig / NBASE_SQR as int64;
                newdig = newdig.wrapping_sub(carry.wrapping_mul(NBASE_SQR as int64));
            } else {
                carry = 0;
            }
            *remainder.offset(i as isize + 1) = newdig;
            i -= 1;
        }
        *remainder.add(0) = carry;

        if *remainder.add(0) < 0 {
            /*
             * The remainder is negative, so the approximate quotient is too
             * large.  Correct by reducing the quotient by one and adding the
             * divisor to the remainder until the remainder is positive.  We
             * expect the quotient to be off by at most one, which has been
             * borne out in all testing, but not conclusively proven, so we
             * allow for larger corrections, just in case.
             */
            loop {
                /* Add the divisor to the remainder */
                carry = 0;
                i = var2ndigitpairs - 1;
                while i > 0 {
                    /* int64 + int32 + int64, in int64 */
                    newdig = (*remainder.offset(i as isize))
                        .wrapping_add(*divisor.offset(i as isize) as int64)
                        .wrapping_add(carry);
                    if newdig >= NBASE_SQR as int64 {
                        *remainder.offset(i as isize) = newdig.wrapping_sub(NBASE_SQR as int64);
                        carry = 1;
                    } else {
                        *remainder.offset(i as isize) = newdig;
                        carry = 0;
                    }
                    i -= 1;
                }
                /* int32 + int64, in int64 */
                *remainder.add(0) = (*remainder.add(0))
                    .wrapping_add((*divisor.add(0) as int64).wrapping_add(carry));

                /* Subtract 1 from the quotient (propagating carries later) */
                *dividend.offset(qi as isize - 1) =
                    (*dividend.offset(qi as isize - 1)).wrapping_sub(1);

                if *remainder.add(0) >= 0 {
                    break;
                }
            }
        } else {
            /*
             * The remainder is nonnegative.  If it's greater than or equal to
             * the divisor, then the approximate quotient is too small and
             * must be corrected.  As above, we don't expect to have to apply
             * more than one correction, but allow for it just in case.
             */
            loop {
                let mut less: bool = false;

                /* Is remainder < divisor? */
                i = 0;
                while i < var2ndigitpairs {
                    /* the int32 is converted to int64 for the comparisons */
                    if *remainder.offset(i as isize) < *divisor.offset(i as isize) as int64 {
                        less = true;
                        break;
                    }
                    if *remainder.offset(i as isize) > *divisor.offset(i as isize) as int64 {
                        break; /* remainder > divisor */
                    }
                    i += 1;
                }
                if less {
                    break; /* quotient is correct */
                }

                /* Subtract the divisor from the remainder */
                carry = 0;
                i = var2ndigitpairs - 1;
                while i > 0 {
                    /* int64 - int32 + int64, in int64 */
                    newdig = (*remainder.offset(i as isize))
                        .wrapping_sub(*divisor.offset(i as isize) as int64)
                        .wrapping_add(carry);
                    if newdig < 0 {
                        *remainder.offset(i as isize) = newdig.wrapping_add(NBASE_SQR as int64);
                        carry = -1;
                    } else {
                        *remainder.offset(i as isize) = newdig;
                        carry = 0;
                    }
                    i -= 1;
                }
                *remainder.add(0) = (*remainder.add(0))
                    .wrapping_sub(*divisor.add(0) as int64)
                    .wrapping_add(carry);

                /* Add 1 to the quotient (propagating carries later) */
                *dividend.offset(qi as isize - 1) =
                    (*dividend.offset(qi as isize - 1)).wrapping_add(1);
            }
        }
    }

    /*
     * Because the quotient digits were estimates that might have been off by
     * one (and we didn't bother propagating carries when adjusting the
     * quotient above), some quotient digits might be out of range, so do a
     * final carry propagation pass to normalize back to base NBASE^2, and
     * construct the base-NBASE result digits.  Note that this is still done
     * at full precision w/guard digits.
     */
    alloc_var(result, res_ndigits);
    res_digits = (*result).digits;
    carry = 0;
    i = res_ndigitpairs - 1;
    while i >= 0 {
        newdig = (*dividend.offset(i as isize)).wrapping_add(carry);
        if newdig < 0 {
            carry = (newdig.wrapping_neg().wrapping_sub(1) / NBASE_SQR as int64)
                .wrapping_neg()
                .wrapping_sub(1);
            newdig = newdig.wrapping_sub(carry.wrapping_mul(NBASE_SQR as int64));
        } else if newdig >= NBASE_SQR as int64 {
            carry = newdig / NBASE_SQR as int64;
            newdig = newdig.wrapping_sub(carry.wrapping_mul(NBASE_SQR as int64));
        } else {
            carry = 0;
        }
        /* (uint32) newdig, then the int NBASE is converted to unsigned */
        *res_digits.offset((2 * i + 1) as isize) =
            ((newdig as uint32) % NBASE as uint32) as NumericDigit;
        *res_digits.offset((2 * i) as isize) =
            ((newdig as uint32) / NBASE as uint32) as NumericDigit;
        i -= 1;
    }
    Assert!(carry == 0);

    pfree(dividend as *mut c_void);

    /*
     * Finally, round or truncate the result to the requested precision.
     */
    (*result).weight = res_weight;
    (*result).sign = res_sign;

    /* Round or truncate to target rscale (and set result->dscale) */
    if round {
        round_var(result, rscale);
    } else {
        trunc_var(result, rscale);
    }

    /* Strip leading and trailing zeroes */
    strip_var(result);
}

/*
 * div_var_int() -
 *
 *	Divide a numeric variable by a 32-bit integer with the specified weight.
 *	The quotient var / (ival * NBASE^ival_weight) is stored in result.
 */
/* PERF: the body of div_var_int() is div_var_int_sb(), with no scratch buffer. */
unsafe fn div_var_int(
    var: *const NumericVar,
    ival: c_int,
    ival_weight: c_int,
    result: *mut NumericVar,
    rscale: c_int,
    round: bool,
) {
    div_var_int_sb(var, ival, ival_weight, result, rscale, round, null_mut(), 0)
}

/*
 * PERF: div_var_int() with an optional scratch digit buffer, see
 * scratch_digitbuf_alloc().
 */
#[allow(clippy::too_many_arguments)]
unsafe fn div_var_int_sb(
    var: *const NumericVar,
    ival: c_int,
    ival_weight: c_int,
    result: *mut NumericVar,
    rscale: c_int,
    round: bool,
    sbuf: *mut NumericDigit,
    slen: c_int,
) {
    pg_func!(div_var_int);
    let var_digits: *mut NumericDigit = (*var).digits;
    let var_ndigits: c_int = (*var).ndigits;
    let res_sign: c_int;
    let res_weight: c_int;
    let mut res_ndigits: c_int;
    let res_buf: *mut NumericDigit;
    let res_digits: *mut NumericDigit;
    let divisor: uint32;
    let mut i: c_int;

    /* Guard against division by zero */
    if ival == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DIVISION_BY_ZERO),
            errmsg!("division by zero")
        );
    }

    /* Result zero check */
    if var_ndigits == 0 {
        zero_var(result);
        (*result).dscale = rscale;
        return;
    }

    /*
     * Determine the result sign, weight and number of digits to calculate.
     * The weight figured here is correct if the emitted quotient has no
     * leading zero digits; otherwise strip_var() will fix things up.
     */
    if (*var).sign == NUMERIC_POS {
        res_sign = if ival > 0 { NUMERIC_POS } else { NUMERIC_NEG };
    } else {
        res_sign = if ival > 0 { NUMERIC_NEG } else { NUMERIC_POS };
    }
    res_weight = (*var).weight.wrapping_sub(ival_weight);
    /* The number of accurate result digits we need to produce: */
    res_ndigits = res_weight
        .wrapping_add(1)
        .wrapping_add(rscale.wrapping_add(DEC_DIGITS).wrapping_sub(1) / DEC_DIGITS);
    /* ... but always at least 1 */
    res_ndigits = Max(res_ndigits, 1);
    /* If rounding needed, figure one more digit to ensure correct result */
    if round {
        res_ndigits = res_ndigits.wrapping_add(1);
    }

    res_buf = scratch_digitbuf_alloc(res_ndigits.wrapping_add(1), sbuf, slen);
    *res_buf.add(0) = 0; /* spare digit for later rounding */
    res_digits = res_buf.add(1);

    /*
     * Now compute the quotient digits.  This is the short division algorithm
     * described in Knuth volume 2, section 4.3.1 exercise 16, except that we
     * allow the divisor to exceed the internal base.
     *
     * In this algorithm, the carry from one digit to the next is at most
     * divisor - 1.  Therefore, while processing the next digit, carry may
     * become as large as divisor * NBASE - 1, and so it requires a 64-bit
     * integer if this exceeds UINT_MAX.
     */
    /* the int abs(ival) is converted to uint32 */
    divisor = abs(ival) as uint32;

    /* the int NBASE is converted to unsigned */
    if divisor <= UINT_MAX / NBASE as c_uint {
        /* carry cannot overflow 32 bits */
        let mut carry: uint32 = 0;

        /*
         * "carry * NBASE + (i < var_ndigits ? var_digits[i] : 0)": the int
         * NBASE and the int conditional (the digit is promoted) are
         * converted to uint32.
         */
        i = 0;
        while i < res_ndigits {
            carry = carry.wrapping_mul(NBASE as uint32).wrapping_add(
                (if i < var_ndigits {
                    *var_digits.offset(i as isize) as c_int
                } else {
                    0
                }) as uint32,
            );
            *res_digits.offset(i as isize) = (carry / divisor) as NumericDigit;
            carry %= divisor;
            i += 1;
        }
    } else {
        /* carry may exceed 32 bits */
        let mut carry: uint64 = 0;

        /* as above, in uint64; the uint32 divisor is converted to uint64 */
        i = 0;
        while i < res_ndigits {
            carry = carry.wrapping_mul(NBASE as uint64).wrapping_add(
                (if i < var_ndigits {
                    *var_digits.offset(i as isize) as c_int
                } else {
                    0
                }) as uint64,
            );
            *res_digits.offset(i as isize) = (carry / divisor as uint64) as NumericDigit;
            carry %= divisor as uint64;
            i += 1;
        }
    }

    /* Store the quotient in result */
    digitbuf_free((*result).buf);
    (*result).ndigits = res_ndigits;
    (*result).buf = scratch_buf_owner(res_buf, sbuf);
    (*result).digits = res_digits;
    (*result).weight = res_weight;
    (*result).sign = res_sign;

    /* Round or truncate to target rscale (and set result->dscale) */
    if round {
        round_var(result, rscale);
    } else {
        trunc_var(result, rscale);
    }

    /* Strip leading/trailing zeroes */
    strip_var(result);
}

/* #ifdef HAVE_INT128 (c.h defines it exactly when there is PG_INT128_TYPE) */
/*
 * div_var_int64() -
 *
 *	Divide a numeric variable by a 64-bit integer with the specified weight.
 *	The quotient var / (ival * NBASE^ival_weight) is stored in result.
 *
 *	This duplicates the logic in div_var_int(), so any changes made there
 *	should be made here too.
 */
#[cfg(PG_INT128_TYPE)]
unsafe fn div_var_int64(
    var: *const NumericVar,
    ival: int64,
    ival_weight: c_int,
    result: *mut NumericVar,
    rscale: c_int,
    round: bool,
) {
    pg_func!(div_var_int64);
    let var_digits: *mut NumericDigit = (*var).digits;
    let var_ndigits: c_int = (*var).ndigits;
    let res_sign: c_int;
    let res_weight: c_int;
    let mut res_ndigits: c_int;
    let res_buf: *mut NumericDigit;
    let res_digits: *mut NumericDigit;
    let divisor: uint64;
    let mut i: c_int;

    /* Guard against division by zero */
    if ival == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DIVISION_BY_ZERO),
            errmsg!("division by zero")
        );
    }

    /* Result zero check */
    if var_ndigits == 0 {
        zero_var(result);
        (*result).dscale = rscale;
        return;
    }

    /*
     * Determine the result sign, weight and number of digits to calculate.
     * The weight figured here is correct if the emitted quotient has no
     * leading zero digits; otherwise strip_var() will fix things up.
     */
    if (*var).sign == NUMERIC_POS {
        res_sign = if ival > 0 { NUMERIC_POS } else { NUMERIC_NEG };
    } else {
        res_sign = if ival > 0 { NUMERIC_NEG } else { NUMERIC_POS };
    }
    res_weight = (*var).weight.wrapping_sub(ival_weight);
    /* The number of accurate result digits we need to produce: */
    res_ndigits = res_weight
        .wrapping_add(1)
        .wrapping_add(rscale.wrapping_add(DEC_DIGITS).wrapping_sub(1) / DEC_DIGITS);
    /* ... but always at least 1 */
    res_ndigits = Max(res_ndigits, 1);
    /* If rounding needed, figure one more digit to ensure correct result */
    if round {
        res_ndigits = res_ndigits.wrapping_add(1);
    }

    res_buf = digitbuf_alloc(res_ndigits.wrapping_add(1));
    *res_buf.add(0) = 0; /* spare digit for later rounding */
    res_digits = res_buf.add(1);

    /*
     * Now compute the quotient digits.  This is the short division algorithm
     * described in Knuth volume 2, section 4.3.1 exercise 16, except that we
     * allow the divisor to exceed the internal base.
     *
     * In this algorithm, the carry from one digit to the next is at most
     * divisor - 1.  Therefore, while processing the next digit, carry may
     * become as large as divisor * NBASE - 1, and so it requires a 128-bit
     * integer if this exceeds PG_UINT64_MAX.
     */
    /* the int64 i64abs(ival) is converted to uint64 */
    divisor = i64abs(ival) as uint64;

    /* the int NBASE is converted to uint64 */
    if divisor <= PG_UINT64_MAX / NBASE as uint64 {
        /* carry cannot overflow 64 bits */
        let mut carry: uint64 = 0;

        /*
         * "carry * NBASE + (i < var_ndigits ? var_digits[i] : 0)": the int
         * NBASE and the int conditional (the digit is promoted) are
         * converted to uint64.
         */
        i = 0;
        while i < res_ndigits {
            carry = carry.wrapping_mul(NBASE as uint64).wrapping_add(
                (if i < var_ndigits {
                    *var_digits.offset(i as isize) as c_int
                } else {
                    0
                }) as uint64,
            );
            *res_digits.offset(i as isize) = (carry / divisor) as NumericDigit;
            carry %= divisor;
            i += 1;
        }
    } else {
        /* carry may exceed 64 bits */
        let mut carry: uint128 = 0;

        /* as above, in uint128; the uint64 divisor is converted to uint128 */
        i = 0;
        while i < res_ndigits {
            carry = carry.wrapping_mul(NBASE as uint128).wrapping_add(
                (if i < var_ndigits {
                    *var_digits.offset(i as isize) as c_int
                } else {
                    0
                }) as uint128,
            );
            *res_digits.offset(i as isize) = (carry / divisor as uint128) as NumericDigit;
            carry %= divisor as uint128;
            i += 1;
        }
    }

    /* Store the quotient in result */
    digitbuf_free((*result).buf);
    (*result).ndigits = res_ndigits;
    (*result).buf = res_buf;
    (*result).digits = res_digits;
    (*result).weight = res_weight;
    (*result).sign = res_sign;

    /* Round or truncate to target rscale (and set result->dscale) */
    if round {
        round_var(result, rscale);
    } else {
        trunc_var(result, rscale);
    }

    /* Strip leading/trailing zeroes */
    strip_var(result);
}
/* #endif */

/*
 * Default scale selection for division
 *
 * Returns the appropriate result scale for the division result.
 */
unsafe fn select_div_scale(var1: *const NumericVar, var2: *const NumericVar) -> c_int {
    let mut weight1: c_int;
    let mut weight2: c_int;
    let mut qweight: c_int;
    let mut i: c_int;
    let mut firstdigit1: NumericDigit;
    let mut firstdigit2: NumericDigit;
    let mut rscale: c_int;

    /*
     * The result scale of a division isn't specified in any SQL standard. For
     * PostgreSQL we select a result scale that will give at least
     * NUMERIC_MIN_SIG_DIGITS significant digits, so that numeric gives a
     * result no less accurate than float8; but use a scale not less than
     * either input's display scale.
     */

    /* Get the actual (normalized) weight and first digit of each input */

    weight1 = 0; /* values to use if var1 is zero */
    firstdigit1 = 0;
    i = 0;
    while i < (*var1).ndigits {
        firstdigit1 = *(*var1).digits.offset(i as isize);
        if firstdigit1 != 0 {
            weight1 = (*var1).weight.wrapping_sub(i);
            break;
        }
        i += 1;
    }

    weight2 = 0; /* values to use if var2 is zero */
    firstdigit2 = 0;
    i = 0;
    while i < (*var2).ndigits {
        firstdigit2 = *(*var2).digits.offset(i as isize);
        if firstdigit2 != 0 {
            weight2 = (*var2).weight.wrapping_sub(i);
            break;
        }
        i += 1;
    }

    /*
     * Estimate weight of quotient.  If the two first digits are equal, we
     * can't be sure, but assume that var1 is less than var2.
     */
    qweight = weight1.wrapping_sub(weight2);
    if firstdigit1 <= firstdigit2 {
        qweight = qweight.wrapping_sub(1);
    }

    /* Select result scale */
    rscale = NUMERIC_MIN_SIG_DIGITS.wrapping_sub(qweight.wrapping_mul(DEC_DIGITS));
    rscale = Max(rscale, (*var1).dscale);
    rscale = Max(rscale, (*var2).dscale);
    rscale = Max(rscale, NUMERIC_MIN_DISPLAY_SCALE);
    rscale = Min(rscale, NUMERIC_MAX_DISPLAY_SCALE);

    rscale
}

/*
 * mod_var() -
 *
 *	Calculate the modulo of two numerics at variable level
 */
unsafe fn mod_var(var1: *const NumericVar, var2: *const NumericVar, result: *mut NumericVar) {
    let mut tmp: NumericVar = zeroed(); /* uninitialized in the C */

    init_var(&raw mut tmp);

    /* ---------
     * We do this using the equation
     *		mod(x,y) = x - trunc(x/y)*y
     * div_var can be persuaded to give us trunc(x/y) directly.
     * ----------
     */
    div_var(var1, var2, &raw mut tmp, 0, false, true);

    mul_var(var2, &raw const tmp, &raw mut tmp, (*var2).dscale);

    sub_var(var1, &raw const tmp, result);

    free_var(&raw mut tmp);
}

/*
 * div_mod_var() -
 *
 *	Calculate the truncated integer quotient and numeric remainder of two
 *	numeric variables.  The remainder is precise to var2's dscale.
 */
unsafe fn div_mod_var(
    var1: *const NumericVar,
    var2: *const NumericVar,
    quot: *mut NumericVar,
    rem: *mut NumericVar,
) {
    let mut q: NumericVar = zeroed(); /* uninitialized in the C */
    let mut r: NumericVar = zeroed(); /* uninitialized in the C */

    init_var(&raw mut q);
    init_var(&raw mut r);

    /*
     * Use div_var() with exact = false to get an initial estimate for the
     * integer quotient (truncated towards zero).  This might be slightly
     * inaccurate, but we correct it below.
     */
    div_var(var1, var2, &raw mut q, 0, false, false);

    /* Compute initial estimate of remainder using the quotient estimate. */
    mul_var(var2, &raw const q, &raw mut r, (*var2).dscale);
    sub_var(var1, &raw const r, &raw mut r);

    /*
     * Adjust the results if necessary --- the remainder should have the same
     * sign as var1, and its absolute value should be less than the absolute
     * value of var2.
     */
    while r.ndigits != 0 && r.sign != (*var1).sign {
        /* The absolute value of the quotient is too large */
        if (*var1).sign == (*var2).sign {
            sub_var(&raw const q, &raw const const_one, &raw mut q);
            add_var(&raw const r, var2, &raw mut r);
        } else {
            add_var(&raw const q, &raw const const_one, &raw mut q);
            sub_var(&raw const r, var2, &raw mut r);
        }
    }

    while cmp_abs(&raw const r, var2) >= 0 {
        /* The absolute value of the quotient is too small */
        if (*var1).sign == (*var2).sign {
            add_var(&raw const q, &raw const const_one, &raw mut q);
            sub_var(&raw const r, var2, &raw mut r);
        } else {
            sub_var(&raw const q, &raw const const_one, &raw mut q);
            add_var(&raw const r, var2, &raw mut r);
        }
    }

    set_var_from_var(&raw const q, quot);
    set_var_from_var(&raw const r, rem);

    free_var(&raw mut q);
    free_var(&raw mut r);
}

/*
 * ceil_var() -
 *
 *	Return the smallest integer greater than or equal to the argument
 *	on variable level
 */
unsafe fn ceil_var(var: *const NumericVar, result: *mut NumericVar) {
    let mut tmp: NumericVar = zeroed(); /* uninitialized in the C */

    init_var(&raw mut tmp);
    set_var_from_var(var, &raw mut tmp);

    trunc_var(&raw mut tmp, 0);

    if (*var).sign == NUMERIC_POS && cmp_var(var, &raw const tmp) != 0 {
        add_var(&raw const tmp, &raw const const_one, &raw mut tmp);
    }

    set_var_from_var(&raw const tmp, result);
    free_var(&raw mut tmp);
}

/*
 * floor_var() -
 *
 *	Return the largest integer equal to or less than the argument
 *	on variable level
 */
unsafe fn floor_var(var: *const NumericVar, result: *mut NumericVar) {
    let mut tmp: NumericVar = zeroed(); /* uninitialized in the C */

    init_var(&raw mut tmp);
    set_var_from_var(var, &raw mut tmp);

    trunc_var(&raw mut tmp, 0);

    if (*var).sign == NUMERIC_NEG && cmp_var(var, &raw const tmp) != 0 {
        sub_var(&raw const tmp, &raw const const_one, &raw mut tmp);
    }

    set_var_from_var(&raw const tmp, result);
    free_var(&raw mut tmp);
}

/*
 * gcd_var() -
 *
 *	Calculate the greatest common divisor of two numerics at variable level
 */
#[allow(clippy::manual_swap)] /* the C swaps var1 and var2 by hand */
unsafe fn gcd_var(
    mut var1: *const NumericVar,
    mut var2: *const NumericVar,
    result: *mut NumericVar,
) {
    let res_dscale: c_int;
    let cmp: c_int;
    let mut tmp_arg: NumericVar = zeroed(); /* uninitialized in the C */
    let mut mod_: NumericVar = zeroed(); /* uninitialized in the C; "mod" */

    res_dscale = Max((*var1).dscale, (*var2).dscale);

    /*
     * Arrange for var1 to be the number with the greater absolute value.
     *
     * This would happen automatically in the loop below, but avoids an
     * expensive modulo operation.
     */
    cmp = cmp_abs(var1, var2);
    if cmp < 0 {
        let tmp: *const NumericVar = var1;

        var1 = var2;
        var2 = tmp;
    }

    /*
     * Also avoid the taking the modulo if the inputs have the same absolute
     * value, or if the smaller input is zero.
     */
    if cmp == 0 || (*var2).ndigits == 0 {
        set_var_from_var(var1, result);
        (*result).sign = NUMERIC_POS;
        (*result).dscale = res_dscale;
        return;
    }

    init_var(&raw mut tmp_arg);
    init_var(&raw mut mod_);

    /* Use the Euclidean algorithm to find the GCD */
    set_var_from_var(var1, &raw mut tmp_arg);
    set_var_from_var(var2, result);

    loop {
        /* this loop can take a while, so allow it to be interrupted */
        CHECK_FOR_INTERRUPTS();

        mod_var(&raw const tmp_arg, result, &raw mut mod_);
        if mod_.ndigits == 0 {
            break;
        }
        set_var_from_var(result, &raw mut tmp_arg);
        set_var_from_var(&raw const mod_, result);
    }
    (*result).sign = NUMERIC_POS;
    (*result).dscale = res_dscale;

    free_var(&raw mut tmp_arg);
    free_var(&raw mut mod_);
}

/*
 * sqrt_var() -
 *
 *	Compute the square root of x using the Karatsuba Square Root algorithm.
 *	NOTE: we allow rscale < 0 here, implying rounding before the decimal
 *	point.
 */
unsafe fn sqrt_var(arg: *const NumericVar, result: *mut NumericVar, rscale: c_int) {
    pg_func!(sqrt_var);
    let stat: c_int;
    let res_weight: c_int;
    let mut res_ndigits: c_int;
    let mut src_ndigits: c_int;
    let mut step: c_int;
    let mut ndigits: [c_int; 32] = [0; 32]; /* uninitialized in the C */
    let mut blen: c_int;
    let mut arg_int64: int64;
    let mut src_idx: c_int;
    let mut s_int64: int64;
    let mut r_int64: int64;
    let mut s_var: NumericVar = zeroed(); /* uninitialized in the C */
    let mut r_var: NumericVar = zeroed(); /* uninitialized in the C */
    let mut a0_var: NumericVar = zeroed(); /* uninitialized in the C */
    let mut a1_var: NumericVar = zeroed(); /* uninitialized in the C */
    let mut q_var: NumericVar = zeroed(); /* uninitialized in the C */
    let mut u_var: NumericVar = zeroed(); /* uninitialized in the C */

    stat = cmp_var(arg, &raw const const_zero);
    if stat == 0 {
        zero_var(result);
        (*result).dscale = rscale;
        return;
    }

    /*
     * SQL2003 defines sqrt() in terms of power, so we need to emit the right
     * SQLSTATE error code if the operand is negative.
     */
    if stat < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_ARGUMENT_FOR_POWER_FUNCTION),
            errmsg!("cannot take square root of a negative number")
        );
    }

    init_var(&raw mut s_var);
    init_var(&raw mut r_var);
    init_var(&raw mut a0_var);
    init_var(&raw mut a1_var);
    init_var(&raw mut q_var);
    init_var(&raw mut u_var);

    /*
     * The result weight is half the input weight, rounded towards minus
     * infinity --- res_weight = floor(arg->weight / 2).
     */
    if (*arg).weight >= 0 {
        res_weight = (*arg).weight / 2;
    } else {
        res_weight = -((*arg).weight.wrapping_neg().wrapping_sub(1) / 2 + 1);
    }

    /*
     * Number of NBASE digits to compute.  To ensure correct rounding, compute
     * at least 1 extra decimal digit.  We explicitly allow rscale to be
     * negative here, but must always compute at least 1 NBASE digit.  Thus
     * res_ndigits = res_weight + 1 + ceil((rscale + 1) / DEC_DIGITS) or 1.
     */
    if rscale.wrapping_add(1) >= 0 {
        res_ndigits = res_weight
            .wrapping_add(1)
            .wrapping_add(rscale.wrapping_add(DEC_DIGITS) / DEC_DIGITS);
    } else {
        res_ndigits = res_weight
            .wrapping_add(1)
            .wrapping_sub(rscale.wrapping_neg().wrapping_sub(1) / DEC_DIGITS);
    }
    res_ndigits = Max(res_ndigits, 1);

    /*
     * Number of source NBASE digits logically required to produce a result
     * with this precision --- every digit before the decimal point, plus 2
     * for each result digit after the decimal point (or minus 2 for each
     * result digit we round before the decimal point).
     */
    src_ndigits = (*arg).weight.wrapping_add(1).wrapping_add(
        res_ndigits
            .wrapping_sub(res_weight)
            .wrapping_sub(1)
            .wrapping_mul(2),
    );
    src_ndigits = Max(src_ndigits, 1);

    /* ----------
     * From this point on, we treat the input and the result as integers and
     * compute the integer square root and remainder using the Karatsuba
     * Square Root algorithm, which may be written recursively as follows:
     *
     *	SqrtRem(n = a3*b^3 + a2*b^2 + a1*b + a0):
     *		[ for some base b, and coefficients a0,a1,a2,a3 chosen so that
     *		  0 <= a0,a1,a2 < b and a3 >= b/4 ]
     *		Let (s,r) = SqrtRem(a3*b + a2)
     *		Let (q,u) = DivRem(r*b + a1, 2*s)
     *		Let s = s*b + q
     *		Let r = u*b + a0 - q^2
     *		If r < 0 Then
     *			Let r = r + s
     *			Let s = s - 1
     *			Let r = r + s
     *		Return (s,r)
     *
     * See "Karatsuba Square Root", Paul Zimmermann, INRIA Research Report
     * RR-3805, November 1999.  At the time of writing this was available
     * on the net at <https://hal.inria.fr/inria-00072854>.
     *
     * The way to read the assumption "n = a3*b^3 + a2*b^2 + a1*b + a0" is
     * "choose a base b such that n requires at least four base-b digits to
     * express; then those digits are a3,a2,a1,a0, with a3 possibly larger
     * than b".  For optimal performance, b should have approximately a
     * quarter the number of digits in the input, so that the outer square
     * root computes roughly twice as many digits as the inner one.  For
     * simplicity, we choose b = NBASE^blen, an integer power of NBASE.
     *
     * We implement the algorithm iteratively rather than recursively, to
     * allow the working variables to be reused.  With this approach, each
     * digit of the input is read precisely once --- src_idx tracks the number
     * of input digits used so far.
     *
     * The array ndigits[] holds the number of NBASE digits of the input that
     * will have been used at the end of each iteration, which roughly doubles
     * each time.  Note that the array elements are stored in reverse order,
     * so if the final iteration requires src_ndigits = 37 input digits, the
     * array will contain [37,19,11,7,5,3], and we would start by computing
     * the square root of the 3 most significant NBASE digits.
     *
     * In each iteration, we choose blen to be the largest integer for which
     * the input number has a3 >= b/4, when written in the form above.  In
     * general, this means blen = src_ndigits / 4 (truncated), but if
     * src_ndigits is a multiple of 4, that might lead to the coefficient a3
     * being less than b/4 (if the first input digit is less than NBASE/4), in
     * which case we choose blen = src_ndigits / 4 - 1.  The number of digits
     * in the inner square root is then src_ndigits - 2*blen.  So, for
     * example, if we have src_ndigits = 26 initially, the array ndigits[]
     * will be either [26,14,8,4] or [26,14,8,6,4], depending on the size of
     * the first input digit.
     *
     * Additionally, we can put an upper bound on the number of steps required
     * as follows --- suppose that the number of source digits is an n-bit
     * number in the range [2^(n-1), 2^n-1], then blen will be in the range
     * [2^(n-3)-1, 2^(n-2)-1] and the number of digits in the inner square
     * root will be in the range [2^(n-2), 2^(n-1)+1].  In the next step, blen
     * will be in the range [2^(n-4)-1, 2^(n-3)] and the number of digits in
     * the next inner square root will be in the range [2^(n-3), 2^(n-2)+1].
     * This pattern repeats, and in the worst case the array ndigits[] will
     * contain [2^n-1, 2^(n-1)+1, 2^(n-2)+1, ... 9, 5, 3], and the computation
     * will require n steps.  Therefore, since all digit array sizes are
     * signed 32-bit integers, the number of steps required is guaranteed to
     * be less than 32.
     * ----------
     */
    /*
     * ndigits[] is indexed with step, which stays below 32 as the comment
     * above shows; the C does not check it, and the index here is checked.
     */
    step = 0;
    loop {
        ndigits[step as usize] = src_ndigits;
        if src_ndigits <= 4 {
            break;
        }

        /* Choose b so that a3 >= b/4, as described above */
        blen = src_ndigits / 4;
        /* the digit is promoted to int */
        if blen * 4 == src_ndigits && (*(*arg).digits.add(0) as c_int) < NBASE / 4 {
            blen -= 1;
        }

        /* Number of digits in the next step (inner square root) */
        src_ndigits -= 2 * blen;
        step += 1;
    }

    /*
     * First iteration (innermost square root and remainder):
     *
     * Here src_ndigits <= 4, and the input fits in an int64.  Its square root
     * has at most 9 decimal digits, so estimate it using double precision
     * arithmetic, which will in fact almost certainly return the correct
     * result with no further correction required.
     */
    /* the digits are converted to int64, the int NBASE likewise */
    arg_int64 = *(*arg).digits.add(0) as int64;
    src_idx = 1;
    while src_idx < src_ndigits {
        arg_int64 = arg_int64.wrapping_mul(NBASE as int64);
        if src_idx < (*arg).ndigits {
            arg_int64 = arg_int64.wrapping_add(*(*arg).digits.offset(src_idx as isize) as int64);
        }
        src_idx += 1;
    }

    /* (int64) sqrt(...): the square root of an int64 is well within int64 */
    s_int64 = sqrt(arg_int64 as c_double) as int64;
    r_int64 = arg_int64.wrapping_sub(s_int64.wrapping_mul(s_int64));

    /*
     * Use Newton's method to correct the result, if necessary.
     *
     * This uses integer division with truncation to compute the truncated
     * integer square root by iterating using the formula x -> (x + n/x) / 2.
     * This is known to converge to isqrt(n), unless n+1 is a perfect square.
     * If n+1 is a perfect square, the sequence will oscillate between the two
     * values isqrt(n) and isqrt(n)+1, so we can be assured of convergence by
     * checking the remainder.
     */
    while r_int64 < 0 || r_int64 > s_int64.wrapping_mul(2) {
        s_int64 = s_int64.wrapping_add(arg_int64 / s_int64) / 2;
        r_int64 = arg_int64.wrapping_sub(s_int64.wrapping_mul(s_int64));
    }

    /*
     * Iterations with src_ndigits <= 8:
     *
     * The next 1 or 2 iterations compute larger (outer) square roots with
     * src_ndigits <= 8, so the result still fits in an int64 (even though the
     * input no longer does) and we can continue to compute using int64
     * variables to avoid more expensive numeric computations.
     *
     * It is fairly easy to see that there is no risk of the intermediate
     * values below overflowing 64-bit integers.  In the worst case, the
     * previous iteration will have computed a 3-digit square root (of a
     * 6-digit input less than NBASE^6 / 4), so at the start of this
     * iteration, s will be less than NBASE^3 / 2 = 10^12 / 2, and r will be
     * less than 10^12.  In this case, blen will be 1, so numer will be less
     * than 10^17, and denom will be less than 10^12 (and hence u will also be
     * less than 10^12).  Finally, since q^2 = u*b + a0 - r, we can also be
     * sure that q^2 < 10^17.  Therefore all these quantities fit comfortably
     * in 64-bit integers.
     */
    step -= 1;
    while step >= 0 && {
        src_ndigits = ndigits[step as usize];
        src_ndigits <= 8
    } {
        let mut b: c_int;
        let mut a0: c_int;
        let mut a1: c_int;
        let mut i: c_int;
        let numer: int64;
        let denom: int64;
        let q: int64;
        let u: int64;

        blen = (src_ndigits - src_idx) / 2;

        /* Extract a1 and a0, and compute b */
        a0 = 0;
        a1 = 0;
        b = 1;

        /* the digits are promoted to int */
        i = 0;
        while i < blen {
            b = b.wrapping_mul(NBASE);
            a1 = a1.wrapping_mul(NBASE);
            if src_idx < (*arg).ndigits {
                a1 = a1.wrapping_add(*(*arg).digits.offset(src_idx as isize) as c_int);
            }
            i += 1;
            src_idx += 1;
        }

        i = 0;
        while i < blen {
            a0 = a0.wrapping_mul(NBASE);
            if src_idx < (*arg).ndigits {
                a0 = a0.wrapping_add(*(*arg).digits.offset(src_idx as isize) as c_int);
            }
            i += 1;
            src_idx += 1;
        }

        /* Compute (q,u) = DivRem(r*b + a1, 2*s) */
        /* the ints b, a1 and a0 are converted to int64 */
        numer = r_int64.wrapping_mul(b as int64).wrapping_add(a1 as int64);
        denom = s_int64.wrapping_mul(2);
        q = numer / denom;
        u = numer.wrapping_sub(q.wrapping_mul(denom));

        /* Compute s = s*b + q and r = u*b + a0 - q^2 */
        s_int64 = s_int64.wrapping_mul(b as int64).wrapping_add(q);
        r_int64 = u
            .wrapping_mul(b as int64)
            .wrapping_add(a0 as int64)
            .wrapping_sub(q.wrapping_mul(q));

        if r_int64 < 0 {
            /* s is too large by 1; set r += s, s--, r += s */
            r_int64 = r_int64.wrapping_add(s_int64);
            s_int64 = s_int64.wrapping_sub(1);
            r_int64 = r_int64.wrapping_add(s_int64);
        }

        Assert!(src_idx == src_ndigits); /* All input digits consumed */
        step -= 1;
    }

    /*
     * On platforms with 128-bit integer support, we can further delay the
     * need to use numeric variables.
     */
    /* #ifdef HAVE_INT128 */
    #[cfg(PG_INT128_TYPE)]
    {
        if step >= 0 {
            let mut s_int128: int128;
            let mut r_int128: int128;

            /* the int64s are converted to int128 */
            s_int128 = s_int64 as int128;
            r_int128 = r_int64 as int128;

            /*
             * Iterations with src_ndigits <= 16:
             *
             * The result fits in an int128 (even though the input doesn't) so we
             * use int128 variables to avoid more expensive numeric computations.
             */
            while step >= 0 && {
                src_ndigits = ndigits[step as usize];
                src_ndigits <= 16
            } {
                let mut b: int64;
                let mut a0: int64;
                let mut a1: int64;
                let mut i: int64;
                let numer: int128;
                let denom: int128;
                let q: int128;
                let u: int128;

                blen = (src_ndigits - src_idx) / 2;

                /* Extract a1 and a0, and compute b */
                a0 = 0;
                a1 = 0;
                b = 1;

                /*
                 * "i < blen" compares in int64; the int NBASE and the digits
                 * are converted to int64
                 */
                i = 0;
                while i < blen as int64 {
                    b = b.wrapping_mul(NBASE as int64);
                    a1 = a1.wrapping_mul(NBASE as int64);
                    if src_idx < (*arg).ndigits {
                        a1 = a1.wrapping_add(*(*arg).digits.offset(src_idx as isize) as int64);
                    }
                    i += 1;
                    src_idx += 1;
                }

                i = 0;
                while i < blen as int64 {
                    a0 = a0.wrapping_mul(NBASE as int64);
                    if src_idx < (*arg).ndigits {
                        a0 = a0.wrapping_add(*(*arg).digits.offset(src_idx as isize) as int64);
                    }
                    i += 1;
                    src_idx += 1;
                }

                /* Compute (q,u) = DivRem(r*b + a1, 2*s) */
                /* the int64s b, a1 and a0 are converted to int128 */
                numer = r_int128
                    .wrapping_mul(b as int128)
                    .wrapping_add(a1 as int128);
                denom = s_int128.wrapping_mul(2);
                q = numer / denom;
                u = numer.wrapping_sub(q.wrapping_mul(denom));

                /* Compute s = s*b + q and r = u*b + a0 - q^2 */
                s_int128 = s_int128.wrapping_mul(b as int128).wrapping_add(q);
                r_int128 = u
                    .wrapping_mul(b as int128)
                    .wrapping_add(a0 as int128)
                    .wrapping_sub(q.wrapping_mul(q));

                if r_int128 < 0 {
                    /* s is too large by 1; set r += s, s--, r += s */
                    r_int128 = r_int128.wrapping_add(s_int128);
                    s_int128 = s_int128.wrapping_sub(1);
                    r_int128 = r_int128.wrapping_add(s_int128);
                }

                Assert!(src_idx == src_ndigits); /* All input digits consumed */
                step -= 1;
            }

            /*
             * All remaining iterations require numeric variables.  Convert the
             * integer values to NumericVar and continue.  Note that in the final
             * iteration we don't need the remainder, so we can save a few cycles
             * there by not fully computing it.
             */
            int128_to_numericvar(s_int128, &raw mut s_var);
            if step >= 0 {
                int128_to_numericvar(r_int128, &raw mut r_var);
            }
        } else {
            int64_to_numericvar(s_int64, &raw mut s_var);
            /* step < 0, so we certainly don't need r */
        }
    }
    /* #else							/* !HAVE_INT128 */ */
    #[cfg(not(PG_INT128_TYPE))]
    {
        int64_to_numericvar(s_int64, &raw mut s_var);
        if step >= 0 {
            int64_to_numericvar(r_int64, &raw mut r_var);
        }
    }
    /* #endif							/* HAVE_INT128 */ */

    /*
     * The remaining iterations with src_ndigits > 8 (or 16, if have int128)
     * use numeric variables.
     */
    while step >= 0 {
        let mut tmp_len: c_int;

        src_ndigits = ndigits[step as usize];
        blen = (src_ndigits - src_idx) / 2;

        /* Extract a1 and a0 */
        if src_idx < (*arg).ndigits {
            tmp_len = Min(blen, (*arg).ndigits - src_idx);
            alloc_var(&raw mut a1_var, tmp_len);
            /* int * size_t, in size_t */
            memcpy(
                a1_var.digits as *mut c_void,
                (*arg).digits.offset(src_idx as isize) as *const c_void,
                (tmp_len as Size).wrapping_mul(size_of::<NumericDigit>()),
            );
            a1_var.weight = blen - 1;
            a1_var.sign = NUMERIC_POS;
            a1_var.dscale = 0;
            strip_var(&raw mut a1_var);
        } else {
            zero_var(&raw mut a1_var);
            a1_var.dscale = 0;
        }
        src_idx += blen;

        if src_idx < (*arg).ndigits {
            tmp_len = Min(blen, (*arg).ndigits - src_idx);
            alloc_var(&raw mut a0_var, tmp_len);
            /* int * size_t, in size_t */
            memcpy(
                a0_var.digits as *mut c_void,
                (*arg).digits.offset(src_idx as isize) as *const c_void,
                (tmp_len as Size).wrapping_mul(size_of::<NumericDigit>()),
            );
            a0_var.weight = blen - 1;
            a0_var.sign = NUMERIC_POS;
            a0_var.dscale = 0;
            strip_var(&raw mut a0_var);
        } else {
            zero_var(&raw mut a0_var);
            a0_var.dscale = 0;
        }
        src_idx += blen;

        /* Compute (q,u) = DivRem(r*b + a1, 2*s) */
        set_var_from_var(&raw const r_var, &raw mut q_var);
        q_var.weight = q_var.weight.wrapping_add(blen);
        add_var(&raw const q_var, &raw const a1_var, &raw mut q_var);
        add_var(&raw const s_var, &raw const s_var, &raw mut u_var);
        div_mod_var(
            &raw const q_var,
            &raw const u_var,
            &raw mut q_var,
            &raw mut u_var,
        );

        /* Compute s = s*b + q */
        s_var.weight = s_var.weight.wrapping_add(blen);
        add_var(&raw const s_var, &raw const q_var, &raw mut s_var);

        /*
         * Compute r = u*b + a0 - q^2.
         *
         * In the final iteration, we don't actually need r; we just need to
         * know whether it is negative, so that we know whether to adjust s.
         * So instead of the final subtraction we can just compare.
         */
        u_var.weight = u_var.weight.wrapping_add(blen);
        add_var(&raw const u_var, &raw const a0_var, &raw mut u_var);
        mul_var(&raw const q_var, &raw const q_var, &raw mut q_var, 0);

        if step > 0 {
            /* Need r for later iterations */
            sub_var(&raw const u_var, &raw const q_var, &raw mut r_var);
            if r_var.sign == NUMERIC_NEG {
                /* s is too large by 1; set r += s, s--, r += s */
                add_var(&raw const r_var, &raw const s_var, &raw mut r_var);
                sub_var(&raw const s_var, &raw const const_one, &raw mut s_var);
                add_var(&raw const r_var, &raw const s_var, &raw mut r_var);
            }
        } else {
            /* Don't need r anymore, except to test if s is too large by 1 */
            if cmp_var(&raw const u_var, &raw const q_var) < 0 {
                sub_var(&raw const s_var, &raw const const_one, &raw mut s_var);
            }
        }

        Assert!(src_idx == src_ndigits); /* All input digits consumed */
        step -= 1;
    }

    /*
     * Construct the final result, rounding it to the requested precision.
     */
    set_var_from_var(&raw const s_var, result);
    (*result).weight = res_weight;
    (*result).sign = NUMERIC_POS;

    /* Round to target rscale (and set result->dscale) */
    round_var(result, rscale);

    /* Strip leading and trailing zeroes */
    strip_var(result);

    free_var(&raw mut s_var);
    free_var(&raw mut r_var);
    free_var(&raw mut a0_var);
    free_var(&raw mut a1_var);
    free_var(&raw mut q_var);
    free_var(&raw mut u_var);
}

/*
 * exp_var() -
 *
 *	Raise e to the power of x, computed to rscale fractional digits
 */
/* the C's literals, which are not exactly LOG10_E, LOG10_2 or LN_10 */
#[allow(clippy::approx_constant)]
unsafe fn exp_var(arg: *const NumericVar, result: *mut NumericVar, rscale: c_int) {
    pg_func!(exp_var);
    let mut x: NumericVar = zeroed(); /* uninitialized in the C */
    let mut elem: NumericVar = zeroed(); /* uninitialized in the C */
    let mut ni: c_int;
    let mut val: c_double;
    let dweight: c_int;
    let mut ndiv2: c_int;
    let mut sig_digits: c_int;
    let mut local_rscale: c_int;

    init_var(&raw mut x);
    init_var(&raw mut elem);

    set_var_from_var(arg, &raw mut x);

    /*
     * Estimate the dweight of the result using floating point arithmetic, so
     * that we can choose an appropriate local rscale for the calculation.
     */
    val = numericvar_to_double_no_overflow(&raw const x);

    /* Guard against overflow/underflow */
    /* If you change this limit, see also power_var()'s limit */
    /* the int product is converted to double */
    if fabs(val) >= (NUMERIC_MAX_RESULT_SCALE * 3) as c_double {
        if val > 0.0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                errmsg!("value overflows numeric format")
            );
        }
        zero_var(result);
        (*result).dscale = rscale;
        return;
    }

    /* decimal weight = log10(e^x) = x * log10(e) */
    /* (int): fabs(val) < 6000 here, by the test above */
    dweight = (val * 0.434294481903252) as c_int;

    /*
     * Reduce x to the range -0.01 <= x <= 0.01 (approximately) by dividing by
     * 2^ndiv2, to improve the convergence rate of the Taylor series.
     *
     * Note that the overflow check above ensures that fabs(x) < 6000, which
     * means that ndiv2 <= 20 here.
     */
    if fabs(val) > 0.01 {
        ndiv2 = 1;
        val /= 2.0;

        while fabs(val) > 0.01 {
            ndiv2 += 1;
            val /= 2.0;
        }

        local_rscale = x.dscale.wrapping_add(ndiv2);
        div_var_int(&raw const x, 1 << ndiv2, 0, &raw mut x, local_rscale, true);
    } else {
        ndiv2 = 0;
    }

    /*
     * Set the scale for the Taylor series expansion.  The final result has
     * (dweight + rscale + 1) significant digits.  In addition, we have to
     * raise the Taylor series result to the power 2^ndiv2, which introduces
     * an error of up to around log10(2^ndiv2) digits, so work with this many
     * extra digits of precision (plus a few more for good measure).
     */
    /* the int ndiv2 is converted to double; the (int) is of a small value */
    sig_digits = 1i32
        .wrapping_add(dweight)
        .wrapping_add(rscale)
        .wrapping_add((ndiv2 as c_double * 0.301029995663981) as c_int);
    sig_digits = Max(sig_digits, 0).wrapping_add(8);

    local_rscale = sig_digits.wrapping_sub(1);

    /*
     * Use the Taylor series
     *
     * exp(x) = 1 + x + x^2/2! + x^3/3! + ...
     *
     * Given the limited range of x, this should converge reasonably quickly.
     * We run the series until the terms fall below the local_rscale limit.
     */
    add_var(&raw const const_one, &raw const x, result);

    mul_var(&raw const x, &raw const x, &raw mut elem, local_rscale);
    ni = 2;
    div_var_int(&raw const elem, ni, 0, &raw mut elem, local_rscale, true);

    while elem.ndigits != 0 {
        add_var(result, &raw const elem, result);

        mul_var(&raw const elem, &raw const x, &raw mut elem, local_rscale);
        ni = ni.wrapping_add(1);
        div_var_int(&raw const elem, ni, 0, &raw mut elem, local_rscale, true);
    }

    /*
     * Compensate for the argument range reduction.  Since the weight of the
     * result doubles with each multiplication, we can reduce the local rscale
     * as we proceed.
     */
    /* "while (ndiv2-- > 0)": ndiv2 is not read after the loop */
    while ndiv2 > 0 {
        ndiv2 -= 1;
        local_rscale =
            sig_digits.wrapping_sub((*result).weight.wrapping_mul(2).wrapping_mul(DEC_DIGITS));
        local_rscale = Max(local_rscale, NUMERIC_MIN_DISPLAY_SCALE);
        mul_var(result, result, result, local_rscale);
    }

    /* Round to requested rscale */
    round_var(result, rscale);

    free_var(&raw mut x);
    free_var(&raw mut elem);
}

/*
 * Estimate the dweight of the most significant decimal digit of the natural
 * logarithm of a number.
 *
 * Essentially, we're approximating log10(abs(ln(var))).  This is used to
 * determine the appropriate rscale when computing natural logarithms.
 *
 * Note: many callers call this before range-checking the input.  Therefore,
 * we must be robust against values that are invalid to apply ln() to.
 * We don't wish to throw an error here, so just return zero in such cases.
 */
/* the C's literals, which are not exactly LOG10_E, LOG10_2 or LN_10 */
#[allow(clippy::approx_constant)]
unsafe fn estimate_ln_dweight(var: *const NumericVar) -> c_int {
    let ln_dweight: c_int;

    /* Caller should fail on ln(negative), but for the moment return zero */
    if (*var).sign != NUMERIC_POS {
        return 0;
    }

    if cmp_var(var, &raw const const_zero_point_nine) >= 0
        && cmp_var(var, &raw const const_one_point_one) <= 0
    {
        /*
         * 0.9 <= var <= 1.1
         *
         * ln(var) has a negative weight (possibly very large).  To get a
         * reasonably accurate result, estimate it using ln(1+x) ~= x.
         */
        let mut x: NumericVar = zeroed(); /* uninitialized in the C */

        init_var(&raw mut x);
        sub_var(var, &raw const const_one, &raw mut x);

        if x.ndigits > 0 {
            /* Use weight of most significant decimal digit of x */
            /*
             * The digit is converted to double; sub_var() stripped x, so it
             * is 1 to NBASE-1 and the (int) log10 is 0 to 3.
             */
            ln_dweight = x
                .weight
                .wrapping_mul(DEC_DIGITS)
                .wrapping_add(log10(*x.digits.add(0) as c_double) as c_int);
        } else {
            /* x = 0.  Since ln(1) = 0 exactly, we don't need extra digits */
            ln_dweight = 0;
        }

        free_var(&raw mut x);
    } else {
        /*
         * Estimate the logarithm using the first couple of digits from the
         * input number.  This will give an accurate result whenever the input
         * is not too close to 1.
         */
        if (*var).ndigits > 0 {
            let mut digits: c_int;
            let mut dweight: c_int;
            let ln_var: c_double;

            /* the digits are promoted to int */
            digits = *(*var).digits.add(0) as c_int;
            dweight = (*var).weight.wrapping_mul(DEC_DIGITS);

            if (*var).ndigits > 1 {
                digits = digits
                    .wrapping_mul(NBASE)
                    .wrapping_add(*(*var).digits.add(1) as c_int);
                dweight = dweight.wrapping_sub(DEC_DIGITS);
            }

            /*----------
             * We have var ~= digits * 10^dweight
             * so ln(var) ~= ln(digits) + dweight * ln(10)
             *----------
             */
            /* the int dweight is converted to double */
            ln_var = log(digits as c_double) + dweight as c_double * 2.302585092994046;
            /*
             * (int) log10(fabs(ln_var)): for a normalized var this is about
             * 10 at most, but an unnormalized one (a leading zero digit)
             * would give log(0), so the conversion is the compiled C's.
             */
            ln_dweight = pg_sys::cconv::double_to_int_as_c(log10(fabs(ln_var)));
        } else {
            /* Caller should fail on ln(0), but for the moment return zero */
            ln_dweight = 0;
        }
    }

    ln_dweight
}

/*
 * ln_var() -
 *
 *	Compute the natural log of x
 */
/* the C's literals, which are not exactly LOG10_E, LOG10_2 or LN_10 */
#[allow(clippy::approx_constant)]
unsafe fn ln_var(arg: *const NumericVar, result: *mut NumericVar, rscale: c_int) {
    pg_func!(ln_var);
    let mut x: NumericVar = zeroed(); /* uninitialized in the C */
    let mut xx: NumericVar = zeroed(); /* uninitialized in the C */
    let mut ni: c_int;
    let mut elem: NumericVar = zeroed(); /* uninitialized in the C */
    let mut fact: NumericVar = zeroed(); /* uninitialized in the C */
    let mut nsqrt: c_int;
    let mut local_rscale: c_int;
    let cmp: c_int;

    cmp = cmp_var(arg, &raw const const_zero);
    if cmp == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_ARGUMENT_FOR_LOG),
            errmsg!("cannot take logarithm of zero")
        );
    } else if cmp < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_ARGUMENT_FOR_LOG),
            errmsg!("cannot take logarithm of a negative number")
        );
    }

    init_var(&raw mut x);
    init_var(&raw mut xx);
    init_var(&raw mut elem);
    init_var(&raw mut fact);

    set_var_from_var(arg, &raw mut x);
    set_var_from_var(&raw const const_two, &raw mut fact);

    /*
     * Reduce input into range 0.9 < x < 1.1 with repeated sqrt() operations.
     *
     * The final logarithm will have up to around rscale+6 significant digits.
     * Each sqrt() will roughly halve the weight of x, so adjust the local
     * rscale as we work so that we keep this many significant digits at each
     * step (plus a few more for good measure).
     *
     * Note that we allow local_rscale < 0 during this input reduction
     * process, which implies rounding before the decimal point.  sqrt_var()
     * explicitly supports this, and it significantly reduces the work
     * required to reduce very large inputs to the required range.  Once the
     * input reduction is complete, x.weight will be 0 and its display scale
     * will be non-negative again.
     */
    nsqrt = 0;
    while cmp_var(&raw const x, &raw const const_zero_point_nine) <= 0 {
        local_rscale = rscale
            .wrapping_sub(x.weight.wrapping_mul(DEC_DIGITS) / 2)
            .wrapping_add(8);
        sqrt_var(&raw const x, &raw mut x, local_rscale);
        mul_var(&raw const fact, &raw const const_two, &raw mut fact, 0);
        nsqrt = nsqrt.wrapping_add(1);
    }
    while cmp_var(&raw const x, &raw const const_one_point_one) >= 0 {
        local_rscale = rscale
            .wrapping_sub(x.weight.wrapping_mul(DEC_DIGITS) / 2)
            .wrapping_add(8);
        sqrt_var(&raw const x, &raw mut x, local_rscale);
        mul_var(&raw const fact, &raw const const_two, &raw mut fact, 0);
        nsqrt = nsqrt.wrapping_add(1);
    }

    /*
     * We use the Taylor series for 0.5 * ln((1+z)/(1-z)),
     *
     * z + z^3/3 + z^5/5 + ...
     *
     * where z = (x-1)/(x+1) is in the range (approximately) -0.053 .. 0.048
     * due to the above range-reduction of x.
     *
     * The convergence of this is not as fast as one would like, but is
     * tolerable given that z is small.
     *
     * The Taylor series result will be multiplied by 2^(nsqrt+1), which has a
     * decimal weight of (nsqrt+1) * log10(2), so work with this many extra
     * digits of precision (plus a few more for good measure).
     */
    /* the int nsqrt + 1 is converted to double; the (int) is of a small value */
    local_rscale = rscale
        .wrapping_add((nsqrt.wrapping_add(1) as c_double * 0.301029995663981) as c_int)
        .wrapping_add(8);

    sub_var(&raw const x, &raw const const_one, result);
    add_var(&raw const x, &raw const const_one, &raw mut elem);
    div_var(result, &raw const elem, result, local_rscale, true, false);
    set_var_from_var(result, &raw mut xx);
    mul_var(result, result, &raw mut x, local_rscale);

    ni = 1;

    loop {
        ni = ni.wrapping_add(2);
        mul_var(&raw const xx, &raw const x, &raw mut xx, local_rscale);
        div_var_int(&raw const xx, ni, 0, &raw mut elem, local_rscale, true);

        if elem.ndigits == 0 {
            break;
        }

        add_var(result, &raw const elem, result);

        if elem.weight
            < (*result)
                .weight
                .wrapping_sub(local_rscale.wrapping_mul(2) / DEC_DIGITS)
        {
            break;
        }
    }

    /* Compensate for argument range reduction, round to requested rscale */
    mul_var(result, &raw const fact, result, rscale);

    free_var(&raw mut x);
    free_var(&raw mut xx);
    free_var(&raw mut elem);
    free_var(&raw mut fact);
}

/*
 * log_var() -
 *
 *	Compute the logarithm of num in a given base.
 *
 *	Note: this routine chooses dscale of the result.
 */
unsafe fn log_var(base: *const NumericVar, num: *const NumericVar, result: *mut NumericVar) {
    let mut ln_base: NumericVar = zeroed(); /* uninitialized in the C */
    let mut ln_num: NumericVar = zeroed(); /* uninitialized in the C */
    let ln_base_dweight: c_int;
    let ln_num_dweight: c_int;
    let result_dweight: c_int;
    let mut rscale: c_int;
    let mut ln_base_rscale: c_int;
    let mut ln_num_rscale: c_int;

    init_var(&raw mut ln_base);
    init_var(&raw mut ln_num);

    /* Estimated dweights of ln(base), ln(num) and the final result */
    ln_base_dweight = estimate_ln_dweight(base);
    ln_num_dweight = estimate_ln_dweight(num);
    result_dweight = ln_num_dweight.wrapping_sub(ln_base_dweight);

    /*
     * Select the scale of the result so that it will have at least
     * NUMERIC_MIN_SIG_DIGITS significant digits and is not less than either
     * input's display scale.
     */
    rscale = NUMERIC_MIN_SIG_DIGITS.wrapping_sub(result_dweight);
    rscale = Max(rscale, (*base).dscale);
    rscale = Max(rscale, (*num).dscale);
    rscale = Max(rscale, NUMERIC_MIN_DISPLAY_SCALE);
    rscale = Min(rscale, NUMERIC_MAX_DISPLAY_SCALE);

    /*
     * Set the scales for ln(base) and ln(num) so that they each have more
     * significant digits than the final result.
     */
    ln_base_rscale = rscale
        .wrapping_add(result_dweight)
        .wrapping_sub(ln_base_dweight)
        .wrapping_add(8);
    ln_base_rscale = Max(ln_base_rscale, NUMERIC_MIN_DISPLAY_SCALE);

    ln_num_rscale = rscale
        .wrapping_add(result_dweight)
        .wrapping_sub(ln_num_dweight)
        .wrapping_add(8);
    ln_num_rscale = Max(ln_num_rscale, NUMERIC_MIN_DISPLAY_SCALE);

    /* Form natural logarithms */
    ln_var(base, &raw mut ln_base, ln_base_rscale);
    ln_var(num, &raw mut ln_num, ln_num_rscale);

    /* Divide and round to the required scale */
    div_var(
        &raw const ln_num,
        &raw const ln_base,
        result,
        rscale,
        true,
        false,
    );

    free_var(&raw mut ln_num);
    free_var(&raw mut ln_base);
}

/*
 * power_var() -
 *
 *	Raise base to the power of exp
 *
 *	Note: this routine chooses dscale of the result.
 */
/* the C's literals, which are not exactly LOG10_E, LOG10_2 or LN_10 */
#[allow(clippy::approx_constant)]
unsafe fn power_var(mut base: *const NumericVar, exp: *const NumericVar, result: *mut NumericVar) {
    pg_func!(power_var);
    let res_sign: c_int;
    let mut abs_base: NumericVar = zeroed(); /* uninitialized in the C */
    let mut ln_base: NumericVar = zeroed(); /* uninitialized in the C */
    let mut ln_num: NumericVar = zeroed(); /* uninitialized in the C */
    let ln_dweight: c_int;
    let mut rscale: c_int;
    let mut sig_digits: c_int;
    let mut local_rscale: c_int;
    let mut val: c_double;

    /* If exp can be represented as an integer, use power_var_int */
    if (*exp).ndigits == 0 || (*exp).ndigits <= (*exp).weight.wrapping_add(1) {
        /* exact integer, but does it fit in int? */
        let mut expval64: int64 = 0; /* set by numericvar_to_int64 */

        if numericvar_to_int64(exp, &raw mut expval64) {
            /* the int limits are converted to int64 */
            if expval64 >= PG_INT32_MIN as int64 && expval64 <= PG_INT32_MAX as int64 {
                /* Okay, use power_var_int */
                power_var_int(base, expval64 as c_int, (*exp).dscale, result);
                return;
            }
        }
    }

    /*
     * This avoids log(0) for cases of 0 raised to a non-integer.  0 ^ 0 is
     * handled by power_var_int().
     */
    if cmp_var(base, &raw const const_zero) == 0 {
        set_var_from_var(&raw const const_zero, result);
        (*result).dscale = NUMERIC_MIN_SIG_DIGITS; /* no need to round */
        return;
    }

    init_var(&raw mut abs_base);
    init_var(&raw mut ln_base);
    init_var(&raw mut ln_num);

    /*
     * If base is negative, insist that exp be an integer.  The result is then
     * positive if exp is even and negative if exp is odd.
     */
    if (*base).sign == NUMERIC_NEG {
        /*
         * Check that exp is an integer.  This error code is defined by the
         * SQL standard, and matches other errors in numeric_power().
         */
        if (*exp).ndigits > 0 && (*exp).ndigits > (*exp).weight.wrapping_add(1) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_ARGUMENT_FOR_POWER_FUNCTION),
                errmsg!("a negative number raised to a non-integer power yields a complex result")
            );
        }

        /* Test if exp is odd or even */
        /* the digit is promoted to int */
        if (*exp).ndigits > 0
            && (*exp).ndigits == (*exp).weight.wrapping_add(1)
            && (*(*exp).digits.offset(((*exp).ndigits - 1) as isize) as c_int & 1) != 0
        {
            res_sign = NUMERIC_NEG;
        } else {
            res_sign = NUMERIC_POS;
        }

        /* Then work with abs(base) below */
        set_var_from_var(base, &raw mut abs_base);
        abs_base.sign = NUMERIC_POS;
        base = &raw const abs_base;
    } else {
        res_sign = NUMERIC_POS;
    }

    /*----------
     * Decide on the scale for the ln() calculation.  For this we need an
     * estimate of the weight of the result, which we obtain by doing an
     * initial low-precision calculation of exp * ln(base).
     *
     * We want result = e ^ (exp * ln(base))
     * so result dweight = log10(result) = exp * ln(base) * log10(e)
     *
     * We also perform a crude overflow test here so that we can exit early if
     * the full-precision result is sure to overflow, and to guard against
     * integer overflow when determining the scale for the real calculation.
     * exp_var() supports inputs up to NUMERIC_MAX_RESULT_SCALE * 3, so the
     * result will overflow if exp * ln(base) >= NUMERIC_MAX_RESULT_SCALE * 3.
     * Since the values here are only approximations, we apply a small fuzz
     * factor to this overflow test and let exp_var() determine the exact
     * overflow threshold so that it is consistent for all inputs.
     *----------
     */
    ln_dweight = estimate_ln_dweight(base);

    /*
     * Set the scale for the low-precision calculation, computing ln(base) to
     * around 8 significant digits.  Note that ln_dweight may be as small as
     * -NUMERIC_DSCALE_MAX, so the scale may exceed NUMERIC_MAX_DISPLAY_SCALE
     * here.
     */
    local_rscale = 8i32.wrapping_sub(ln_dweight);
    local_rscale = Max(local_rscale, NUMERIC_MIN_DISPLAY_SCALE);

    ln_var(base, &raw mut ln_base, local_rscale);

    mul_var(&raw const ln_base, exp, &raw mut ln_num, local_rscale);

    val = numericvar_to_double_no_overflow(&raw const ln_num);

    /* initial overflow/underflow test with fuzz factor */
    /* the int is converted to double */
    if fabs(val) > NUMERIC_MAX_RESULT_SCALE as c_double * 3.01 {
        if val > 0.0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                errmsg!("value overflows numeric format")
            );
        }
        zero_var(result);
        (*result).dscale = NUMERIC_MAX_DISPLAY_SCALE;
        return;
    }

    val *= 0.434294481903252; /* approximate decimal result weight */

    /* choose the result scale */
    /* (int) val: fabs(val) <= 6020 * 0.4343 here, by the test above */
    rscale = NUMERIC_MIN_SIG_DIGITS - val as c_int;
    rscale = Max(rscale, (*base).dscale);
    rscale = Max(rscale, (*exp).dscale);
    rscale = Max(rscale, NUMERIC_MIN_DISPLAY_SCALE);
    rscale = Min(rscale, NUMERIC_MAX_DISPLAY_SCALE);

    /* significant digits required in the result */
    sig_digits = rscale + val as c_int;
    sig_digits = Max(sig_digits, 0);

    /* set the scale for the real exp * ln(base) calculation */
    local_rscale = sig_digits.wrapping_sub(ln_dweight).wrapping_add(8);
    local_rscale = Max(local_rscale, NUMERIC_MIN_DISPLAY_SCALE);

    /* and do the real calculation */

    ln_var(base, &raw mut ln_base, local_rscale);

    mul_var(&raw const ln_base, exp, &raw mut ln_num, local_rscale);

    exp_var(&raw const ln_num, result, rscale);

    if res_sign == NUMERIC_NEG && (*result).ndigits > 0 {
        (*result).sign = NUMERIC_NEG;
    }

    free_var(&raw mut ln_num);
    free_var(&raw mut ln_base);
    free_var(&raw mut abs_base);
}

/*
 * power_var_int() -
 *
 *	Raise base to the power of exp, where exp is an integer.
 *
 *	Note: this routine chooses dscale of the result.
 */
unsafe fn power_var_int(
    base: *const NumericVar,
    exp: c_int,
    exp_dscale: c_int,
    result: *mut NumericVar,
) {
    pg_func!(power_var_int);
    let mut f: c_double;
    let mut p: c_int;
    let mut i: c_int;
    let mut rscale: c_int;
    let mut sig_digits: c_int;
    let mut mask: c_uint;
    let mut neg: bool;
    let mut base_prod: NumericVar = zeroed(); /* uninitialized in the C */
    let mut local_rscale: c_int;

    /*
     * Choose the result scale.  For this we need an estimate of the decimal
     * weight of the result, which we obtain by approximating using double
     * precision arithmetic.
     *
     * We also perform crude overflow/underflow tests here so that we can exit
     * early if the result is sure to overflow/underflow, and to guard against
     * integer overflow when choosing the result scale.
     */
    if (*base).ndigits != 0 {
        /*----------
         * Choose f (double) and p (int) such that base ~= f * 10^p.
         * Then log10(result) = log10(base^exp) ~= exp * (log10(f) + p).
         *----------
         */
        /* the digits and the int NBASE are converted to double */
        f = *(*base).digits.add(0) as c_double;
        p = (*base).weight.wrapping_mul(DEC_DIGITS);

        i = 1;
        while i < (*base).ndigits && i * DEC_DIGITS < 16 {
            f = f * NBASE as c_double + *(*base).digits.offset(i as isize) as c_double;
            p = p.wrapping_sub(DEC_DIGITS);
            i += 1;
        }

        /* the ints exp and p are converted to double */
        f = exp as c_double * (log10(f) + p as c_double); /* approximate decimal result weight */
    } else {
        f = 0.0; /* result is 0 or 1 (weight 0), or error */
    }

    /* overflow/underflow tests with fuzz factors */
    /* the int bounds are converted to double */
    if f > ((NUMERIC_WEIGHT_MAX + 1) * DEC_DIGITS) as c_double {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("value overflows numeric format")
        );
    }
    if f + 1.0 < (-NUMERIC_MAX_DISPLAY_SCALE) as c_double {
        zero_var(result);
        (*result).dscale = NUMERIC_MAX_DISPLAY_SCALE;
        return;
    }

    /*
     * Choose the result scale in the same way as power_var(), so it has at
     * least NUMERIC_MIN_SIG_DIGITS significant digits and is not less than
     * either input's display scale.
     */
    /* (int) f: -1001 <= f <= 131072 here, by the tests above */
    rscale = NUMERIC_MIN_SIG_DIGITS - f as c_int;
    rscale = Max(rscale, (*base).dscale);
    rscale = Max(rscale, exp_dscale);
    rscale = Max(rscale, NUMERIC_MIN_DISPLAY_SCALE);
    rscale = Min(rscale, NUMERIC_MAX_DISPLAY_SCALE);

    /* Handle some common special cases, as well as corner cases */
    match exp {
        0 => {
            /*
             * While 0 ^ 0 can be either 1 or indeterminate (error), we treat
             * it as 1 because most programming languages do this. SQL:2003
             * also requires a return value of 1.
             * https://en.wikipedia.org/wiki/Exponentiation#Zero_to_the_zero_power
             */
            set_var_from_var(&raw const const_one, result);
            (*result).dscale = rscale; /* no need to round */
            return;
        }
        1 => {
            set_var_from_var(base, result);
            round_var(result, rscale);
            return;
        }
        -1 => {
            div_var(&raw const const_one, base, result, rscale, true, true);
            return;
        }
        2 => {
            mul_var(base, base, result, rscale);
            return;
        }
        _ => {}
    }

    /* Handle the special case where the base is zero */
    if (*base).ndigits == 0 {
        if exp < 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DIVISION_BY_ZERO),
                errmsg!("division by zero")
            );
        }
        zero_var(result);
        (*result).dscale = rscale;
        return;
    }

    /*
     * The general case repeatedly multiplies base according to the bit
     * pattern of exp.
     *
     * The local rscale used for each multiplication is varied to keep a fixed
     * number of significant digits, sufficient to give the required result
     * scale.
     */

    /*
     * Approximate number of significant digits in the result.  Note that the
     * underflow test above, together with the choice of rscale, ensures that
     * this approximation is necessarily > 0.
     */
    sig_digits = 1 + rscale + f as c_int;

    /*
     * The multiplications to produce the result may introduce an error of up
     * to around log10(abs(exp)) digits, so work with this many extra digits
     * of precision (plus a few more for good measure).
     */
    /* (int) log(...): exp is at least 2 in absolute value, so this is 0 to 21 */
    sig_digits += log(fabs(exp as c_double)) as c_int + 8;

    /*
     * Now we can proceed with the multiplications.
     */
    neg = exp < 0;
    mask = pg_abs_s32(exp);

    init_var(&raw mut base_prod);
    set_var_from_var(base, &raw mut base_prod);

    if (mask & 1) != 0 {
        set_var_from_var(base, result);
    } else {
        set_var_from_var(&raw const const_one, result);
    }

    loop {
        mask >>= 1;
        if mask == 0 {
            break;
        }

        /*
         * Do the multiplications using rscales large enough to hold the
         * results to the required number of significant digits, but don't
         * waste time by exceeding the scales of the numbers themselves.
         */
        local_rscale =
            sig_digits.wrapping_sub(base_prod.weight.wrapping_mul(2).wrapping_mul(DEC_DIGITS));
        local_rscale = Min(local_rscale, base_prod.dscale.wrapping_mul(2));
        local_rscale = Max(local_rscale, NUMERIC_MIN_DISPLAY_SCALE);

        mul_var(
            &raw const base_prod,
            &raw const base_prod,
            &raw mut base_prod,
            local_rscale,
        );

        if (mask & 1) != 0 {
            local_rscale = sig_digits.wrapping_sub(
                base_prod
                    .weight
                    .wrapping_add((*result).weight)
                    .wrapping_mul(DEC_DIGITS),
            );
            local_rscale = Min(
                local_rscale,
                base_prod.dscale.wrapping_add((*result).dscale),
            );
            local_rscale = Max(local_rscale, NUMERIC_MIN_DISPLAY_SCALE);

            mul_var(&raw const base_prod, result, result, local_rscale);
        }

        /*
         * When abs(base) > 1, the number of digits to the left of the decimal
         * point in base_prod doubles at each iteration, so if exp is large we
         * could easily spend large amounts of time and memory space doing the
         * multiplications.  But once the weight exceeds what will fit in
         * int16, the final result is guaranteed to overflow (or underflow, if
         * exp < 0), so we can give up before wasting too many cycles.
         */
        if base_prod.weight > NUMERIC_WEIGHT_MAX || (*result).weight > NUMERIC_WEIGHT_MAX {
            /* overflow, unless neg, in which case result should be 0 */
            if !neg {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                    errmsg!("value overflows numeric format")
                );
            }
            zero_var(result);
            neg = false;
            break;
        }
    }

    free_var(&raw mut base_prod);

    /* Compensate for input sign, and round to requested rscale */
    if neg {
        div_var(&raw const const_one, result, result, rscale, true, false);
    } else {
        round_var(result, rscale);
    }
}

/*
 * power_ten_int() -
 *
 *	Raise ten to the power of exp, where exp is an integer.  Note that unlike
 *	power_var_int(), this does no overflow/underflow checking or rounding.
 */
unsafe fn power_ten_int(mut exp: c_int, result: *mut NumericVar) {
    /* Construct the result directly, starting from 10^0 = 1 */
    set_var_from_var(&raw const const_one, result);

    /* Scale needed to represent the result exactly */
    (*result).dscale = if exp < 0 { exp.wrapping_neg() } else { 0 };

    /* Base-NBASE weight of result and remaining exponent */
    if exp >= 0 {
        (*result).weight = exp / DEC_DIGITS;
    } else {
        (*result).weight = exp.wrapping_add(1) / DEC_DIGITS - 1;
    }

    exp = exp.wrapping_sub((*result).weight.wrapping_mul(DEC_DIGITS));

    /* Final adjustment of the result's single NBASE digit */
    /* "while (exp-- > 0)": exp is not read after the loop */
    while exp > 0 {
        exp -= 1;
        /* computed in int, converted back to NumericDigit */
        *(*result).digits.add(0) = (*(*result).digits.add(0) as c_int * 10) as NumericDigit;
    }
}

/*
 * random_var() - return a random value in the range [rmin, rmax].
 */
unsafe fn random_var(
    state: *mut pg_prng_state,
    rmin: *const NumericVar,
    rmax: *const NumericVar,
    result: *mut NumericVar,
) {
    pg_func!(random_var);
    let rscale: c_int;
    let mut rlen: NumericVar = zeroed(); /* uninitialized in the C */
    let res_ndigits: c_int;
    let n: c_int;
    let mut pow10: c_int;
    let mut i: c_int;
    let mut rlen64: uint64;
    let mut rlen64_ndigits: c_int;

    rscale = Max((*rmin).dscale, (*rmax).dscale);

    /* Compute rlen = rmax - rmin and check the range bounds */
    init_var(&raw mut rlen);
    sub_var(rmax, rmin, &raw mut rlen);

    if rlen.sign == NUMERIC_NEG {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("lower bound must be less than or equal to upper bound")
        );
    }

    /* Special case for an empty range */
    if rlen.ndigits == 0 {
        set_var_from_var(rmin, result);
        (*result).dscale = rscale;
        free_var(&raw mut rlen);
        return;
    }

    /*
     * Otherwise, select a random value in the range [0, rlen = rmax - rmin],
     * and shift it to the required range by adding rmin.
     */

    /* Required result digits */
    res_ndigits = rlen
        .weight
        .wrapping_add(1)
        .wrapping_add(rscale.wrapping_add(DEC_DIGITS).wrapping_sub(1) / DEC_DIGITS);

    /*
     * To get the required rscale, the final result digit must be a multiple
     * of pow10 = 10^n, where n = (-rscale) mod DEC_DIGITS.
     */
    n = (rscale.wrapping_add(DEC_DIGITS).wrapping_sub(1) / DEC_DIGITS)
        .wrapping_mul(DEC_DIGITS)
        .wrapping_sub(rscale);
    pow10 = 1;
    i = 0;
    while i < n {
        pow10 = pow10.wrapping_mul(10);
        i += 1;
    }

    /*
     * To choose a random value uniformly from the range [0, rlen], we choose
     * from the slightly larger range [0, rlen2], where rlen2 is formed from
     * rlen by copying the first 4 NBASE digits, and setting all remaining
     * decimal digits to "9".
     *
     * Without loss of generality, we can ignore the weight of rlen2 and treat
     * it as a pure integer for the purposes of this discussion.  The process
     * above gives rlen2 + 1 = rlen64 * 10^N, for some integer N, where rlen64
     * is a 64-bit integer formed from the first 4 NBASE digits copied from
     * rlen.  Since this trivially factors into smaller pieces that fit in
     * 64-bit integers, the task of choosing a random value uniformly from the
     * rlen2 + 1 possible values in [0, rlen2] is much simpler.
     *
     * If the random value selected is too large, it is rejected, and we try
     * again until we get a result <= rlen, ensuring that the overall result
     * is uniform (no particular value is any more likely than any other).
     *
     * Since rlen64 holds 4 NBASE digits from rlen, it contains at least
     * DEC_DIGITS * 3 + 1 decimal digits (i.e., at least 13 decimal digits,
     * when DEC_DIGITS is 4). Therefore the probability of needing to reject
     * the value chosen and retry is less than 1e-13.
     */
    /* the digits and the int NBASE are converted to uint64 */
    rlen64 = *rlen.digits.add(0) as uint64;
    rlen64_ndigits = 1;
    while rlen64_ndigits < res_ndigits && rlen64_ndigits < 4 {
        rlen64 = rlen64.wrapping_mul(NBASE as uint64);
        if rlen64_ndigits < rlen.ndigits {
            rlen64 = rlen64.wrapping_add(*rlen.digits.offset(rlen64_ndigits as isize) as uint64);
        }
        rlen64_ndigits += 1;
    }

    /* Loop until we get a result <= rlen */
    loop {
        let res_digits: *mut NumericDigit;
        let mut rand: uint64;
        let mut whole_ndigits: c_int;

        alloc_var(result, res_ndigits);
        (*result).sign = NUMERIC_POS;
        (*result).weight = rlen.weight;
        (*result).dscale = rscale;
        res_digits = (*result).digits;

        /*
         * Set the first rlen64_ndigits using a random value in [0, rlen64].
         *
         * If this is the whole result, and rscale is not a multiple of
         * DEC_DIGITS (pow10 from above is not 1), then we need this to be a
         * multiple of pow10.
         */
        /* the int pow10 is converted to uint64 */
        if rlen64_ndigits == res_ndigits && pow10 != 1 {
            rand = pg_prng_uint64_range(state, 0, rlen64 / pow10 as uint64)
                .wrapping_mul(pow10 as uint64);
        } else {
            rand = pg_prng_uint64_range(state, 0, rlen64);
        }

        /* the int NBASE is converted to uint64 */
        i = rlen64_ndigits - 1;
        while i >= 0 {
            *res_digits.offset(i as isize) = (rand % NBASE as uint64) as NumericDigit;
            rand /= NBASE as uint64;
            i -= 1;
        }

        /*
         * Set the remaining digits to random values in range [0, NBASE),
         * noting that the last digit needs to be a multiple of pow10.
         */
        whole_ndigits = res_ndigits;
        if pow10 != 1 {
            whole_ndigits -= 1;
        }

        /* Set whole digits in groups of 4 for best performance */
        i = rlen64_ndigits;
        while i < whole_ndigits - 3 {
            rand = pg_prng_uint64_range(
                state,
                0,
                (NBASE as uint64) * NBASE as uint64 * NBASE as uint64 * NBASE as uint64 - 1,
            );
            *res_digits.offset(i as isize) = (rand % NBASE as uint64) as NumericDigit;
            i += 1;
            rand /= NBASE as uint64;
            *res_digits.offset(i as isize) = (rand % NBASE as uint64) as NumericDigit;
            i += 1;
            rand /= NBASE as uint64;
            *res_digits.offset(i as isize) = (rand % NBASE as uint64) as NumericDigit;
            i += 1;
            rand /= NBASE as uint64;
            *res_digits.offset(i as isize) = rand as NumericDigit;
            i += 1;
        }

        /* Remaining whole digits */
        /* the int NBASE - 1 is converted to uint64 */
        while i < whole_ndigits {
            rand = pg_prng_uint64_range(state, 0, (NBASE - 1) as uint64);
            *res_digits.offset(i as isize) = rand as NumericDigit;
            i += 1;
        }

        /* Final partial digit (multiple of pow10) */
        /* the ints are converted to uint64 */
        if i < res_ndigits {
            rand = pg_prng_uint64_range(state, 0, (NBASE / pow10 - 1) as uint64)
                .wrapping_mul(pow10 as uint64);
            *res_digits.offset(i as isize) = rand as NumericDigit;
        }

        /* Remove leading/trailing zeroes */
        strip_var(result);

        /* If result > rlen, try again */

        if cmp_var(result, &raw const rlen) <= 0 {
            break;
        }
    }

    /* Offset the result to the required range */
    add_var(result, rmin, result);

    free_var(&raw mut rlen);
}

/* ----------------------------------------------------------------------
 *
 * Following are the lowest level functions that operate unsigned
 * on the variable level
 *
 * ----------------------------------------------------------------------
 */

/* ----------
 * cmp_abs() -
 *
 *	Compare the absolute values of var1 and var2
 *	Returns:	-1 for ABS(var1) < ABS(var2)
 *				0  for ABS(var1) == ABS(var2)
 *				1  for ABS(var1) > ABS(var2)
 * ----------
 */
unsafe fn cmp_abs(var1: *const NumericVar, var2: *const NumericVar) -> c_int {
    cmp_abs_common(
        (*var1).digits,
        (*var1).ndigits,
        (*var1).weight,
        (*var2).digits,
        (*var2).ndigits,
        (*var2).weight,
    )
}

/* ----------
 * cmp_abs_common() -
 *
 *	Main routine of cmp_abs(). This function can be used by both
 *	NumericVar and Numeric.
 * ----------
 */
unsafe fn cmp_abs_common(
    var1digits: *const NumericDigit,
    var1ndigits: c_int,
    mut var1weight: c_int,
    var2digits: *const NumericDigit,
    var2ndigits: c_int,
    mut var2weight: c_int,
) -> c_int {
    let mut i1: c_int = 0;
    let mut i2: c_int = 0;

    /* Check any digits before the first common digit */

    while var1weight > var2weight && i1 < var1ndigits {
        let d: NumericDigit = *var1digits.offset(i1 as isize);
        i1 += 1;
        if d != 0 {
            return 1;
        }
        var1weight -= 1;
    }
    while var2weight > var1weight && i2 < var2ndigits {
        let d: NumericDigit = *var2digits.offset(i2 as isize);
        i2 += 1;
        if d != 0 {
            return -1;
        }
        var2weight -= 1;
    }

    /* At this point, either w1 == w2 or we've run out of digits */

    if var1weight == var2weight {
        while i1 < var1ndigits && i2 < var2ndigits {
            /* the digits are promoted to int */
            let stat: c_int =
                *var1digits.offset(i1 as isize) as c_int - *var2digits.offset(i2 as isize) as c_int;
            i1 += 1;
            i2 += 1;

            if stat != 0 {
                if stat > 0 {
                    return 1;
                }
                return -1;
            }
        }
    }

    /*
     * At this point, we've run out of digits on one side or the other; so any
     * remaining nonzero digits imply that side is larger
     */
    while i1 < var1ndigits {
        let d: NumericDigit = *var1digits.offset(i1 as isize);
        i1 += 1;
        if d != 0 {
            return 1;
        }
    }
    while i2 < var2ndigits {
        let d: NumericDigit = *var2digits.offset(i2 as isize);
        i2 += 1;
        if d != 0 {
            return -1;
        }
    }

    0
}

/*
 * add_abs() -
 *
 *	Add the absolute values of two variables into result.
 *	result might point to one of the operands without danger.
 */
/*
 * PERF: 19.0's add_abs(), with an optional scratch digit buffer, see
 * scratch_digitbuf_alloc().
 */
unsafe fn add_abs_sb(
    var1: *const NumericVar,
    var2: *const NumericVar,
    result: *mut NumericVar,
    sbuf: *mut NumericDigit,
    slen: c_int,
) {
    let res_buf: *mut NumericDigit;
    let res_digits: *mut NumericDigit;
    let mut res_ndigits: c_int;
    let res_weight: c_int;
    let res_rscale: c_int;
    let rscale1: c_int;
    let rscale2: c_int;
    let res_dscale: c_int;
    let mut i: c_int;
    let mut i1: c_int;
    let mut i2: c_int;
    let mut carry: c_int = 0;

    /* copy these values into local vars for speed in inner loop */
    let var1ndigits: c_int = (*var1).ndigits;
    let var2ndigits: c_int = (*var2).ndigits;
    let var1digits: *mut NumericDigit = (*var1).digits;
    let var2digits: *mut NumericDigit = (*var2).digits;

    res_weight = Max((*var1).weight, (*var2).weight).wrapping_add(1);

    res_dscale = Max((*var1).dscale, (*var2).dscale);

    /* Note: here we are figuring rscale in base-NBASE digits */
    rscale1 = (*var1).ndigits.wrapping_sub((*var1).weight).wrapping_sub(1);
    rscale2 = (*var2).ndigits.wrapping_sub((*var2).weight).wrapping_sub(1);
    res_rscale = Max(rscale1, rscale2);

    res_ndigits = res_rscale.wrapping_add(res_weight).wrapping_add(1);
    if res_ndigits <= 0 {
        res_ndigits = 1;
    }

    res_buf = scratch_digitbuf_alloc(res_ndigits.wrapping_add(1), sbuf, slen);
    *res_buf.add(0) = 0; /* spare digit for later rounding */
    res_digits = res_buf.add(1);

    i1 = res_rscale.wrapping_add((*var1).weight).wrapping_add(1);
    i2 = res_rscale.wrapping_add((*var2).weight).wrapping_add(1);
    i = res_ndigits - 1;
    while i >= 0 {
        i1 = i1.wrapping_sub(1);
        i2 = i2.wrapping_sub(1);
        /* the digits are promoted to int */
        if i1 >= 0 && i1 < var1ndigits {
            carry = carry.wrapping_add(*var1digits.offset(i1 as isize) as c_int);
        }
        if i2 >= 0 && i2 < var2ndigits {
            carry = carry.wrapping_add(*var2digits.offset(i2 as isize) as c_int);
        }

        /* the int is converted to NumericDigit */
        if carry >= NBASE {
            *res_digits.offset(i as isize) = carry.wrapping_sub(NBASE) as NumericDigit;
            carry = 1;
        } else {
            *res_digits.offset(i as isize) = carry as NumericDigit;
            carry = 0;
        }
        i -= 1;
    }

    Assert!(carry == 0); /* else we failed to allow for carry out */

    digitbuf_free((*result).buf);
    (*result).ndigits = res_ndigits;
    (*result).buf = scratch_buf_owner(res_buf, sbuf);
    (*result).digits = res_digits;
    (*result).weight = res_weight;
    (*result).dscale = res_dscale;

    /* Remove leading/trailing zeroes */
    strip_var(result);
}

/*
 * sub_abs()
 *
 *	Subtract the absolute value of var2 from the absolute value of var1
 *	and store in result. result might point to one of the operands
 *	without danger.
 *
 *	ABS(var1) MUST BE GREATER OR EQUAL ABS(var2) !!!
 */
/*
 * PERF: 19.0's sub_abs(), with an optional scratch digit buffer, see
 * scratch_digitbuf_alloc().
 */
unsafe fn sub_abs_sb(
    var1: *const NumericVar,
    var2: *const NumericVar,
    result: *mut NumericVar,
    sbuf: *mut NumericDigit,
    slen: c_int,
) {
    let res_buf: *mut NumericDigit;
    let res_digits: *mut NumericDigit;
    let mut res_ndigits: c_int;
    let res_weight: c_int;
    let res_rscale: c_int;
    let rscale1: c_int;
    let rscale2: c_int;
    let res_dscale: c_int;
    let mut i: c_int;
    let mut i1: c_int;
    let mut i2: c_int;
    let mut borrow: c_int = 0;

    /* copy these values into local vars for speed in inner loop */
    let var1ndigits: c_int = (*var1).ndigits;
    let var2ndigits: c_int = (*var2).ndigits;
    let var1digits: *mut NumericDigit = (*var1).digits;
    let var2digits: *mut NumericDigit = (*var2).digits;

    res_weight = (*var1).weight;

    res_dscale = Max((*var1).dscale, (*var2).dscale);

    /* Note: here we are figuring rscale in base-NBASE digits */
    rscale1 = (*var1).ndigits.wrapping_sub((*var1).weight).wrapping_sub(1);
    rscale2 = (*var2).ndigits.wrapping_sub((*var2).weight).wrapping_sub(1);
    res_rscale = Max(rscale1, rscale2);

    res_ndigits = res_rscale.wrapping_add(res_weight).wrapping_add(1);
    if res_ndigits <= 0 {
        res_ndigits = 1;
    }

    res_buf = scratch_digitbuf_alloc(res_ndigits.wrapping_add(1), sbuf, slen);
    *res_buf.add(0) = 0; /* spare digit for later rounding */
    res_digits = res_buf.add(1);

    i1 = res_rscale.wrapping_add((*var1).weight).wrapping_add(1);
    i2 = res_rscale.wrapping_add((*var2).weight).wrapping_add(1);
    i = res_ndigits - 1;
    while i >= 0 {
        i1 = i1.wrapping_sub(1);
        i2 = i2.wrapping_sub(1);
        /* the digits are promoted to int */
        if i1 >= 0 && i1 < var1ndigits {
            borrow = borrow.wrapping_add(*var1digits.offset(i1 as isize) as c_int);
        }
        if i2 >= 0 && i2 < var2ndigits {
            borrow = borrow.wrapping_sub(*var2digits.offset(i2 as isize) as c_int);
        }

        /* the int is converted to NumericDigit */
        if borrow < 0 {
            *res_digits.offset(i as isize) = borrow.wrapping_add(NBASE) as NumericDigit;
            borrow = -1;
        } else {
            *res_digits.offset(i as isize) = borrow as NumericDigit;
            borrow = 0;
        }
        i -= 1;
    }

    Assert!(borrow == 0); /* else caller gave us var1 < var2 */

    digitbuf_free((*result).buf);
    (*result).ndigits = res_ndigits;
    (*result).buf = scratch_buf_owner(res_buf, sbuf);
    (*result).digits = res_digits;
    (*result).weight = res_weight;
    (*result).dscale = res_dscale;

    /* Remove leading/trailing zeroes */
    strip_var(result);
}

/*
 * round_var
 *
 * Round the value of a variable to no more than rscale decimal digits
 * after the decimal point.  NOTE: we allow rscale < 0 here, implying
 * rounding before the decimal point.
 */
unsafe fn round_var(var: *mut NumericVar, rscale: c_int) {
    let digits: *mut NumericDigit = (*var).digits;
    let mut di: c_int;
    let mut ndigits: c_int;
    let mut carry: c_int;

    (*var).dscale = rscale;

    /* decimal digits wanted */
    di = (*var)
        .weight
        .wrapping_add(1)
        .wrapping_mul(DEC_DIGITS)
        .wrapping_add(rscale);

    /*
     * If di = 0, the value loses all digits, but could round up to 1 if its
     * first extra digit is >= 5.  If di < 0 the result must be 0.
     */
    if di < 0 {
        (*var).ndigits = 0;
        (*var).weight = 0;
        (*var).sign = NUMERIC_POS;
    } else {
        /* NBASE digits wanted */
        ndigits = di.wrapping_add(DEC_DIGITS).wrapping_sub(1) / DEC_DIGITS;

        /* 0, or number of decimal digits to keep in last NBASE digit */
        di %= DEC_DIGITS;

        if ndigits < (*var).ndigits || (ndigits == (*var).ndigits && di > 0) {
            (*var).ndigits = ndigits;

            /*
             * #if DEC_DIGITS == 1
             *			/* di must be zero */
             *			carry = (digits[ndigits] >= HALF_NBASE) ? 1 : 0;
             * #else
             *
             * The #else branch, the one compiled (see NBASE above).
             */
            /* the digits are promoted to int */
            if di == 0 {
                carry = if *digits.offset(ndigits as isize) as c_int >= HALF_NBASE {
                    1
                } else {
                    0
                };
            } else {
                /* Must round within last NBASE digit */
                let extra: c_int;
                let mut pow10: c_int;

                /*
                 * #if DEC_DIGITS == 4
                 *				pow10 = round_powers[di];
                 * #elif DEC_DIGITS == 2
                 *				pow10 = 10;
                 * #else
                 * #error unsupported NBASE
                 * #endif
                 *
                 * The DEC_DIGITS == 4 branch.  di is 1 to 3 here.
                 */
                pow10 = round_powers[di as usize];
                ndigits -= 1;
                extra = *digits.offset(ndigits as isize) as c_int % pow10;
                *digits.offset(ndigits as isize) =
                    (*digits.offset(ndigits as isize) as c_int - extra) as NumericDigit;
                carry = 0;
                if extra >= pow10 / 2 {
                    pow10 += *digits.offset(ndigits as isize) as c_int;
                    if pow10 >= NBASE {
                        pow10 -= NBASE;
                        carry = 1;
                    }
                    *digits.offset(ndigits as isize) = pow10 as NumericDigit;
                }
            }
            /* #endif */

            /* Propagate carry if needed */
            while carry != 0 {
                ndigits -= 1;
                carry += *digits.offset(ndigits as isize) as c_int;
                if carry >= NBASE {
                    *digits.offset(ndigits as isize) = (carry - NBASE) as NumericDigit;
                    carry = 1;
                } else {
                    *digits.offset(ndigits as isize) = carry as NumericDigit;
                    carry = 0;
                }
            }

            if ndigits < 0 {
                Assert!(ndigits == -1); /* better not have added > 1 digit */
                Assert!((*var).digits > (*var).buf);
                (*var).digits = (*var).digits.sub(1);
                (*var).ndigits += 1;
                (*var).weight = (*var).weight.wrapping_add(1);
            }
        }
    }
}

/*
 * trunc_var
 *
 * Truncate (towards zero) the value of a variable at rscale decimal digits
 * after the decimal point.  NOTE: we allow rscale < 0 here, implying
 * truncation before the decimal point.
 */
unsafe fn trunc_var(var: *mut NumericVar, rscale: c_int) {
    let mut di: c_int;
    let mut ndigits: c_int;

    (*var).dscale = rscale;

    /* decimal digits wanted */
    di = (*var)
        .weight
        .wrapping_add(1)
        .wrapping_mul(DEC_DIGITS)
        .wrapping_add(rscale);

    /*
     * If di <= 0, the value loses all digits.
     */
    if di <= 0 {
        (*var).ndigits = 0;
        (*var).weight = 0;
        (*var).sign = NUMERIC_POS;
    } else {
        /* NBASE digits wanted */
        ndigits = di.wrapping_add(DEC_DIGITS).wrapping_sub(1) / DEC_DIGITS;

        if ndigits <= (*var).ndigits {
            (*var).ndigits = ndigits;

            /*
             * #if DEC_DIGITS == 1
             *			/* no within-digit stuff to worry about */
             * #else
             *
             * The #else branch, the one compiled (see NBASE above).
             */
            /* 0, or number of decimal digits to keep in last NBASE digit */
            di %= DEC_DIGITS;

            if di > 0 {
                /* Must truncate within last NBASE digit */
                let digits: *mut NumericDigit = (*var).digits;
                let extra: c_int;
                let pow10: c_int;

                /*
                 * #if DEC_DIGITS == 4
                 *				pow10 = round_powers[di];
                 * #elif DEC_DIGITS == 2
                 *				pow10 = 10;
                 * #else
                 * #error unsupported NBASE
                 * #endif
                 *
                 * The DEC_DIGITS == 4 branch.  di is 1 to 3 here.
                 */
                pow10 = round_powers[di as usize];
                ndigits -= 1;
                /* the digit is promoted to int, and the difference converted back */
                extra = *digits.offset(ndigits as isize) as c_int % pow10;
                *digits.offset(ndigits as isize) =
                    (*digits.offset(ndigits as isize) as c_int - extra) as NumericDigit;
            }
            /* #endif */
        }
    }
}

/*
 * strip_var
 *
 * Strip any leading and trailing zeroes from a numeric variable
 */
unsafe fn strip_var(var: *mut NumericVar) {
    let mut digits: *mut NumericDigit = (*var).digits;
    let mut ndigits: c_int = (*var).ndigits;

    /* Strip leading zeroes */
    while ndigits > 0 && *digits == 0 {
        digits = digits.add(1);
        (*var).weight = (*var).weight.wrapping_sub(1);
        ndigits -= 1;
    }

    /* Strip trailing zeroes */
    while ndigits > 0 && *digits.offset((ndigits - 1) as isize) == 0 {
        ndigits -= 1;
    }

    /* If it's zero, normalize the sign and weight */
    if ndigits == 0 {
        (*var).sign = NUMERIC_POS;
        (*var).weight = 0;
    }

    (*var).digits = digits;
    (*var).ndigits = ndigits;
}

/* ----------------------------------------------------------------------
 *
 * Fast sum accumulator functions
 *
 * ----------------------------------------------------------------------
 */

/*
 * Reset the accumulator's value to zero.  The buffers to hold the digits
 * are not free'd.
 */
unsafe fn accum_sum_reset(accum: *mut NumericSumAccum) {
    let mut i: c_int;

    (*accum).dscale = 0;
    i = 0;
    while i < (*accum).ndigits {
        *(*accum).pos_digits.offset(i as isize) = 0;
        *(*accum).neg_digits.offset(i as isize) = 0;
        i += 1;
    }
}

/*
 * Accumulate a new value.
 */
unsafe fn accum_sum_add(accum: *mut NumericSumAccum, val: *const NumericVar) {
    let accum_digits: *mut int32;
    let mut i: c_int;
    let mut val_i: c_int;
    let val_ndigits: c_int;
    let val_digits: *mut NumericDigit;

    /*
     * If we have accumulated too many values since the last carry
     * propagation, do it now, to avoid overflowing.  (We could allow more
     * than NBASE - 1, if we reserved two extra digits, rather than one, for
     * carry propagation.  But even with NBASE - 1, this needs to be done so
     * seldom, that the performance difference is negligible.)
     */
    if (*accum).num_uncarried == NBASE - 1 {
        accum_sum_carry(accum);
    }

    /*
     * Adjust the weight or scale of the old value, so that it can accommodate
     * the new value.
     */
    accum_sum_rescale(accum, val);

    /* */
    if (*val).sign == NUMERIC_POS {
        accum_digits = (*accum).pos_digits;
    } else {
        accum_digits = (*accum).neg_digits;
    }

    /* copy these values into local vars for speed in loop */
    val_ndigits = (*val).ndigits;
    val_digits = (*val).digits;

    i = (*accum).weight.wrapping_sub((*val).weight);
    val_i = 0;
    while val_i < val_ndigits {
        *accum_digits.offset(i as isize) = (*accum_digits.offset(i as isize))
            .wrapping_add(*val_digits.offset(val_i as isize) as int32);
        i += 1;
        val_i += 1;
    }

    (*accum).num_uncarried = (*accum).num_uncarried.wrapping_add(1);
}

/*
 * Propagate carries.
 */
unsafe fn accum_sum_carry(accum: *mut NumericSumAccum) {
    let mut i: c_int;
    let ndigits: c_int;
    let mut dig: *mut int32;
    let mut carry: int32;
    let mut newdig: int32 = 0;

    /*
     * If no new values have been added since last carry propagation, nothing
     * to do.
     */
    if (*accum).num_uncarried == 0 {
        return;
    }

    /*
     * We maintain that the weight of the accumulator is always one larger
     * than needed to hold the current value, before carrying, to make sure
     * there is enough space for the possible extra digit when carry is
     * propagated.  We cannot expand the buffer here, unless we require
     * callers of accum_sum_final() to switch to the right memory context.
     */
    Assert!(*(*accum).pos_digits.add(0) == 0 && *(*accum).neg_digits.add(0) == 0);

    ndigits = (*accum).ndigits;

    /* Propagate carry in the positive sum */
    /* the int NBASE is converted to int32 */
    dig = (*accum).pos_digits;
    carry = 0;
    i = ndigits - 1;
    while i >= 0 {
        newdig = (*dig.offset(i as isize)).wrapping_add(carry);
        if newdig >= NBASE {
            carry = newdig / NBASE;
            newdig = newdig.wrapping_sub(carry.wrapping_mul(NBASE));
        } else {
            carry = 0;
        }
        *dig.offset(i as isize) = newdig;
        i -= 1;
    }
    /* Did we use up the digit reserved for carry propagation? */
    if newdig > 0 {
        (*accum).have_carry_space = false;
    }

    /* And the same for the negative sum */
    dig = (*accum).neg_digits;
    carry = 0;
    i = ndigits - 1;
    while i >= 0 {
        newdig = (*dig.offset(i as isize)).wrapping_add(carry);
        if newdig >= NBASE {
            carry = newdig / NBASE;
            newdig = newdig.wrapping_sub(carry.wrapping_mul(NBASE));
        } else {
            carry = 0;
        }
        *dig.offset(i as isize) = newdig;
        i -= 1;
    }
    if newdig > 0 {
        (*accum).have_carry_space = false;
    }

    (*accum).num_uncarried = 0;
}

/*
 * Re-scale accumulator to accommodate new value.
 *
 * If the new value has more digits than the current digit buffers in the
 * accumulator, enlarge the buffers.
 */
unsafe fn accum_sum_rescale(accum: *mut NumericSumAccum, val: *const NumericVar) {
    let old_weight: c_int = (*accum).weight;
    let old_ndigits: c_int = (*accum).ndigits;
    let mut accum_ndigits: c_int;
    let mut accum_weight: c_int;
    let accum_rscale: c_int;
    let val_rscale: c_int;

    accum_weight = old_weight;
    accum_ndigits = old_ndigits;

    /*
     * Does the new value have a larger weight? If so, enlarge the buffers,
     * and shift the existing value to the new weight, by adding leading
     * zeros.
     *
     * We enforce that the accumulator always has a weight one larger than
     * needed for the inputs, so that we have space for an extra digit at the
     * final carry-propagation phase, if necessary.
     */
    if (*val).weight >= accum_weight {
        accum_weight = (*val).weight.wrapping_add(1);
        accum_ndigits = accum_ndigits.wrapping_add(accum_weight.wrapping_sub(old_weight));
    }
    /*
     * Even though the new value is small, we might've used up the space
     * reserved for the carry digit in the last call to accum_sum_carry().  If
     * so, enlarge to make room for another one.
     */
    else if !(*accum).have_carry_space {
        accum_weight = accum_weight.wrapping_add(1);
        accum_ndigits = accum_ndigits.wrapping_add(1);
    }

    /* Is the new value wider on the right side? */
    accum_rscale = accum_ndigits.wrapping_sub(accum_weight).wrapping_sub(1);
    val_rscale = (*val).ndigits.wrapping_sub((*val).weight).wrapping_sub(1);
    if val_rscale > accum_rscale {
        accum_ndigits = accum_ndigits.wrapping_add(val_rscale.wrapping_sub(accum_rscale));
    }

    if accum_ndigits != old_ndigits || accum_weight != old_weight {
        let new_pos_digits: *mut int32;
        let new_neg_digits: *mut int32;
        let weightdiff: c_int;

        weightdiff = accum_weight.wrapping_sub(old_weight);

        /* int * size_t, in size_t */
        new_pos_digits =
            palloc0((accum_ndigits as Size).wrapping_mul(size_of::<int32>())) as *mut int32;
        new_neg_digits =
            palloc0((accum_ndigits as Size).wrapping_mul(size_of::<int32>())) as *mut int32;

        if !(*accum).pos_digits.is_null() {
            memcpy(
                new_pos_digits.offset(weightdiff as isize) as *mut c_void,
                (*accum).pos_digits as *const c_void,
                (old_ndigits as Size).wrapping_mul(size_of::<int32>()),
            );
            pfree((*accum).pos_digits as *mut c_void);

            memcpy(
                new_neg_digits.offset(weightdiff as isize) as *mut c_void,
                (*accum).neg_digits as *const c_void,
                (old_ndigits as Size).wrapping_mul(size_of::<int32>()),
            );
            pfree((*accum).neg_digits as *mut c_void);
        }

        (*accum).pos_digits = new_pos_digits;
        (*accum).neg_digits = new_neg_digits;

        (*accum).weight = accum_weight;
        (*accum).ndigits = accum_ndigits;

        Assert!(*(*accum).pos_digits.add(0) == 0 && *(*accum).neg_digits.add(0) == 0);
        (*accum).have_carry_space = true;
    }

    if (*val).dscale > (*accum).dscale {
        (*accum).dscale = (*val).dscale;
    }
}

/*
 * Return the current value of the accumulator.  This perform final carry
 * propagation, and adds together the positive and negative sums.
 *
 * Unlike all the other routines, the caller is not required to switch to
 * the memory context that holds the accumulator.
 */
unsafe fn accum_sum_final(accum: *mut NumericSumAccum, result: *mut NumericVar) {
    let mut i: c_int;
    let mut pos_var: NumericVar = zeroed(); /* uninitialized in the C */
    let mut neg_var: NumericVar = zeroed(); /* uninitialized in the C */

    if (*accum).ndigits == 0 {
        set_var_from_var(&raw const const_zero, result);
        return;
    }

    /* Perform final carry */
    accum_sum_carry(accum);

    /*
     * PERF: when the negative sum is zero (every input was positive), 19.0's
     * add_var(pos_var, neg_var) below compares the absolute values: if the
     * positive sum is zero too, zero_var() with dscale = accum->dscale;
     * otherwise sub_abs(pos_var, neg_var), whose result has pos_var's
     * weight, ndigits and digits (minus zero), sign NUMERIC_POS and dscale
     * accum->dscale, in a fresh buffer of ndigits + 1 digits whose first is
     * the spare zero, then stripped.  Build that directly, without the two
     * digit copies (which 19.0 never frees, and which nothing reads
     * afterwards) and the subtraction.
     */
    {
        let ndigits: c_int = (*accum).ndigits;
        let mut neg_zero: bool = true;
        let mut pos_zero: bool = true;
        i = 0;
        while i < ndigits {
            neg_zero &= *(*accum).neg_digits.offset(i as isize) == 0;
            pos_zero &= *(*accum).pos_digits.offset(i as isize) == 0;
            i += 1;
        }
        if neg_zero {
            if pos_zero {
                zero_var(result);
                (*result).dscale = (*accum).dscale;
            } else {
                let res_buf: *mut NumericDigit = digitbuf_alloc(ndigits.wrapping_add(1));
                *res_buf.add(0) = 0; /* spare digit for later rounding */
                i = 0;
                while i < ndigits {
                    Assert!(*(*accum).pos_digits.offset(i as isize) < NBASE);
                    *res_buf.offset(i as isize + 1) =
                        *(*accum).pos_digits.offset(i as isize) as int16;
                    i += 1;
                }
                digitbuf_free((*result).buf);
                (*result).ndigits = ndigits;
                (*result).buf = res_buf;
                (*result).digits = res_buf.add(1);
                (*result).weight = (*accum).weight;
                (*result).sign = NUMERIC_POS;
                (*result).dscale = (*accum).dscale;
                strip_var(result);
            }
            /* Remove leading/trailing zeroes */
            strip_var(result);
            return;
        }
    }

    /* Create NumericVars representing the positive and negative sums */
    init_var(&raw mut pos_var);
    init_var(&raw mut neg_var);

    /* "pos_var.ndigits = neg_var.ndigits = accum->ndigits;" and so on */
    neg_var.ndigits = (*accum).ndigits;
    pos_var.ndigits = neg_var.ndigits;
    neg_var.weight = (*accum).weight;
    pos_var.weight = neg_var.weight;
    neg_var.dscale = (*accum).dscale;
    pos_var.dscale = neg_var.dscale;
    pos_var.sign = NUMERIC_POS;
    neg_var.sign = NUMERIC_NEG;

    pos_var.digits = digitbuf_alloc((*accum).ndigits);
    pos_var.buf = pos_var.digits;
    neg_var.digits = digitbuf_alloc((*accum).ndigits);
    neg_var.buf = neg_var.digits;

    i = 0;
    while i < (*accum).ndigits {
        /* the int NBASE is converted to int32 */
        Assert!(*(*accum).pos_digits.offset(i as isize) < NBASE);
        *pos_var.digits.offset(i as isize) = *(*accum).pos_digits.offset(i as isize) as int16;

        Assert!(*(*accum).neg_digits.offset(i as isize) < NBASE);
        *neg_var.digits.offset(i as isize) = *(*accum).neg_digits.offset(i as isize) as int16;
        i += 1;
    }

    /* And add them together */
    add_var(&raw const pos_var, &raw const neg_var, result);

    /* Remove leading/trailing zeroes */
    strip_var(result);
}

/*
 * Copy an accumulator's state.
 *
 * 'dst' is assumed to be uninitialized beforehand.  No attempt is made at
 * freeing old values.
 */
unsafe fn accum_sum_copy(dst: *mut NumericSumAccum, src: *mut NumericSumAccum) {
    /* int * size_t, in size_t */
    (*dst).pos_digits =
        palloc(((*src).ndigits as Size).wrapping_mul(size_of::<int32>())) as *mut int32;
    (*dst).neg_digits =
        palloc(((*src).ndigits as Size).wrapping_mul(size_of::<int32>())) as *mut int32;

    memcpy(
        (*dst).pos_digits as *mut c_void,
        (*src).pos_digits as *const c_void,
        ((*src).ndigits as Size).wrapping_mul(size_of::<int32>()),
    );
    memcpy(
        (*dst).neg_digits as *mut c_void,
        (*src).neg_digits as *const c_void,
        ((*src).ndigits as Size).wrapping_mul(size_of::<int32>()),
    );
    (*dst).num_uncarried = (*src).num_uncarried;
    (*dst).ndigits = (*src).ndigits;
    (*dst).weight = (*src).weight;
    (*dst).dscale = (*src).dscale;
}

/*
 * Add the current value of 'accum2' into 'accum'.
 */
unsafe fn accum_sum_combine(accum: *mut NumericSumAccum, accum2: *mut NumericSumAccum) {
    let mut tmp_var: NumericVar = zeroed(); /* uninitialized in the C */

    init_var(&raw mut tmp_var);

    accum_sum_final(accum2, &raw mut tmp_var);
    accum_sum_add(accum, &raw const tmp_var);

    free_var(&raw mut tmp_var);
}
