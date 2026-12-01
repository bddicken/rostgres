/*
 * cash.rs
 * Written by D'Arcy J.M. Cain
 * darcy@druid.net
 * http://www.druid.net/darcy/
 *
 * Functions to allow input and output of money normally but store
 * and handle it as 64 bit ints
 *
 * A slightly modified version of this file and a discussion of the
 * workings can be found in the book "Software Solutions in C" by
 * Dale Schumacher, Academic Press, ISBN: 0-12-632360-7 except that
 * this version handles 64 bit numbers and so can hold values up to
 * $92,233,720,368,547,758.07.
 *
 * src/backend/utils/adt/cash.rs
 *
 * Ported from cash.c.
 */

use core::ffi::{c_char, c_int, c_uchar, c_void};
use core::mem::{MaybeUninit, size_of};

use pg_sys::libc::{isdigit, isnan, isspace, memcpy, rint, strlen, strncmp};
use pg_sys::*;

pg_check_decl!(cash_in(_));
pg_check_decl!(cash_out(_));
pg_check_decl!(cash_recv(_));
pg_check_decl!(cash_send(_));
pg_check_decl!(cash_eq(_));
pg_check_decl!(cash_ne(_));
pg_check_decl!(cash_lt(_));
pg_check_decl!(cash_le(_));
pg_check_decl!(cash_gt(_));
pg_check_decl!(cash_ge(_));
pg_check_decl!(cash_cmp(_));
pg_check_decl!(cash_pl(_));
pg_check_decl!(cash_mi(_));
pg_check_decl!(cash_div_cash(_));
pg_check_decl!(cash_mul_flt8(_));
pg_check_decl!(flt8_mul_cash(_));
pg_check_decl!(cash_div_flt8(_));
pg_check_decl!(cash_mul_flt4(_));
pg_check_decl!(flt4_mul_cash(_));
pg_check_decl!(cash_div_flt4(_));
pg_check_decl!(cash_mul_int8(_));
pg_check_decl!(int8_mul_cash(_));
pg_check_decl!(cash_div_int8(_));
pg_check_decl!(cash_mul_int4(_));
pg_check_decl!(int4_mul_cash(_));
pg_check_decl!(cash_div_int4(_));
pg_check_decl!(cash_mul_int2(_));
pg_check_decl!(int2_mul_cash(_));
pg_check_decl!(cash_div_int2(_));
pg_check_decl!(cashlarger(_));
pg_check_decl!(cashsmaller(_));
pg_check_decl!(cash_words(_));
pg_check_decl!(cash_numeric(_));
pg_check_decl!(numeric_cash(_));
pg_check_decl!(int4_cash(_));
pg_check_decl!(int8_cash(_));

/*************************************************************************
 * Private routines
 ************************************************************************/

/*
 * The C's table is a function-local static array of pointers to string
 * literals.  A Rust static must be Sync, which an array of raw pointers is
 * not by default; each pointer here points to a string literal and nothing
 * writes through it.
 */
struct NumWords([*const c_char; 28]);

unsafe impl Sync for NumWords {}

unsafe fn append_num_word(buf: StringInfo, value: Cash) {
    static small_words: NumWords = NumWords([
        c"zero".as_ptr(),
        c"one".as_ptr(),
        c"two".as_ptr(),
        c"three".as_ptr(),
        c"four".as_ptr(),
        c"five".as_ptr(),
        c"six".as_ptr(),
        c"seven".as_ptr(),
        c"eight".as_ptr(),
        c"nine".as_ptr(),
        c"ten".as_ptr(),
        c"eleven".as_ptr(),
        c"twelve".as_ptr(),
        c"thirteen".as_ptr(),
        c"fourteen".as_ptr(),
        c"fifteen".as_ptr(),
        c"sixteen".as_ptr(),
        c"seventeen".as_ptr(),
        c"eighteen".as_ptr(),
        c"nineteen".as_ptr(),
        c"twenty".as_ptr(),
        c"thirty".as_ptr(),
        c"forty".as_ptr(),
        c"fifty".as_ptr(),
        c"sixty".as_ptr(),
        c"seventy".as_ptr(),
        c"eighty".as_ptr(),
        c"ninety".as_ptr(),
    ]);
    /* the array decays to a pointer wherever the C subscripts it */
    let small: *const *const c_char = small_words.0.as_ptr();
    let big: *const *const c_char = small.add(18);
    let tu: c_int = (value % 100) as c_int;

    /* deal with the simple cases first */
    if value <= 20 {
        appendStringInfoString(buf, *small.offset(value as isize));
        return;
    }

    /* is it an even multiple of 100? */
    if tu == 0 {
        appendStringInfo!(buf, "%s hundred", *small.offset((value / 100) as isize));
        return;
    }

    /* more than 99? */
    if value > 99 {
        /* is it an even multiple of 10 other than 10? */
        if value % 10 == 0 && tu > 10 {
            appendStringInfo!(
                buf,
                "%s hundred %s",
                *small.offset((value / 100) as isize),
                *big.offset((tu / 10) as isize)
            );
        } else if tu < 20 {
            appendStringInfo!(
                buf,
                "%s hundred and %s",
                *small.offset((value / 100) as isize),
                *small.offset(tu as isize)
            );
        } else {
            appendStringInfo!(
                buf,
                "%s hundred %s %s",
                *small.offset((value / 100) as isize),
                *big.offset((tu / 10) as isize),
                *small.offset((tu % 10) as isize)
            );
        }
    } else {
        /* is it an even multiple of 10 other than 10? */
        if value % 10 == 0 && tu > 10 {
            appendStringInfoString(buf, *big.offset((tu / 10) as isize));
        } else if tu < 20 {
            appendStringInfoString(buf, *small.offset(tu as isize));
        } else {
            appendStringInfo!(
                buf,
                "%s %s",
                *big.offset((tu / 10) as isize),
                *small.offset((tu % 10) as isize)
            );
        }
    }
}

#[inline(always)]
unsafe fn cash_pl_cash(c1: Cash, c2: Cash) -> Cash {
    pg_func!(cash_pl_cash);
    let mut res: Cash = 0;

    if unlikely(pg_add_s64_overflow(c1, c2, &raw mut res)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("money out of range")
        );
    }

    res
}

#[inline(always)]
unsafe fn cash_mi_cash(c1: Cash, c2: Cash) -> Cash {
    pg_func!(cash_mi_cash);
    let mut res: Cash = 0;

    if unlikely(pg_sub_s64_overflow(c1, c2, &raw mut res)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("money out of range")
        );
    }

    res
}

#[inline(always)]
unsafe fn cash_mul_float8(c: Cash, f: float8) -> Cash {
    pg_func!(cash_mul_float8);
    let res: float8 = rint(float8_mul(c as float8, f));

    if unlikely(isnan(res) != 0 || !FLOAT8_FITS_IN_INT64(res)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("money out of range")
        );
    }

    /* in range, as just checked */
    res as Cash
}

#[inline(always)]
unsafe fn cash_div_float8(c: Cash, f: float8) -> Cash {
    pg_func!(cash_div_float8);
    let res: float8 = rint(float8_div(c as float8, f));

    if unlikely(isnan(res) != 0 || !FLOAT8_FITS_IN_INT64(res)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("money out of range")
        );
    }

    /* in range, as just checked */
    res as Cash
}

#[inline(always)]
unsafe fn cash_mul_int64(c: Cash, i: int64) -> Cash {
    pg_func!(cash_mul_int64);
    let mut res: Cash = 0;

    if unlikely(pg_mul_s64_overflow(c, i, &raw mut res)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("money out of range")
        );
    }

    res
}

#[inline(always)]
unsafe fn cash_div_int64(c: Cash, i: int64) -> Cash {
    pg_func!(cash_div_int64);
    if unlikely(i == 0) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DIVISION_BY_ZERO),
            errmsg!("division by zero")
        );
    }

    /*
     * INT64_MIN / -1 is problematic, since the result can't be represented on
     * a two's-complement machine.  Some machines produce INT64_MIN, some
     * produce zero, some throw an exception.  We can dodge the problem by
     * recognizing that division by -1 is the same as negation.
     */
    if i == -1 {
        if unlikely(c == PG_INT64_MIN) {
            ereport!(
                ERROR,
                errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                errmsg!("money out of range")
            );
        }
        return c.wrapping_neg();
    }

    /* No overflow is possible */
    c / i
}

/*
 * cash_in()
 * Convert a string to a cash data type.
 * Format is [$]###[,]###[.##]
 * Examples: 123.45 $123.45 $123,456.78
 *
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_in(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(cash_in);
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let result: Cash;
    let mut value: Cash = 0;
    let mut dec: Cash = 0;
    let mut sgn: Cash = 1;
    let mut seen_dot: bool = false;
    let mut s: *const c_char = str;
    let mut fpoint: c_int;
    let dsymbol: c_char;
    let ssymbol: *const c_char;
    let psymbol: *const c_char;
    let nsymbol: *const c_char;
    let csymbol: *const c_char;
    let lconvert: *mut lconv = PGLC_localeconv();

    /*
     * frac_digits will be CHAR_MAX in some locales, notably C.  However, just
     * testing for == CHAR_MAX is risky, because of compilers like gcc that
     * "helpfully" let you alter the platform-standard definition of whether
     * char is signed or not.  If we are so unfortunate as to get compiled
     * with a nonstandard -fsigned-char or -funsigned-char switch, then our
     * idea of CHAR_MAX will not agree with libc's. The safest course is not
     * to test for CHAR_MAX at all, but to impose a range check for plausible
     * frac_digits values.
     */
    fpoint = (*lconvert).frac_digits as c_int;
    if fpoint < 0 || fpoint > 10 {
        fpoint = 2; /* best guess in this case, I think */
    }

    /* we restrict dsymbol to be a single byte, but not the other symbols */
    if *(*lconvert).mon_decimal_point != b'\0' as c_char
        && *(*lconvert).mon_decimal_point.add(1) == b'\0' as c_char
    {
        dsymbol = *(*lconvert).mon_decimal_point;
    } else {
        dsymbol = b'.' as c_char;
    }
    if *(*lconvert).mon_thousands_sep != b'\0' as c_char {
        ssymbol = (*lconvert).mon_thousands_sep;
    } else {
        /* ssymbol should not equal dsymbol */
        ssymbol = if dsymbol != b',' as c_char {
            c",".as_ptr()
        } else {
            c".".as_ptr()
        };
    }
    csymbol = if *(*lconvert).currency_symbol != b'\0' as c_char {
        (*lconvert).currency_symbol
    } else {
        c"$".as_ptr()
    };
    psymbol = if *(*lconvert).positive_sign != b'\0' as c_char {
        (*lconvert).positive_sign
    } else {
        c"+".as_ptr()
    };
    nsymbol = if *(*lconvert).negative_sign != b'\0' as c_char {
        (*lconvert).negative_sign
    } else {
        c"-".as_ptr()
    };

    #[cfg(CASHDEBUG)]
    printf!(
        "cashin- precision '%d'; decimal '%c'; thousands '%s'; currency '%s'; positive '%s'; negative '%s'\n",
        fpoint,
        dsymbol as c_int,
        ssymbol,
        csymbol,
        psymbol,
        nsymbol
    );

    /* we need to add all sorts of checking here.  For now just */
    /* strip all leading whitespace and any leading currency symbol */
    while isspace(*s as c_uchar as c_int) != 0 {
        s = s.add(1);
    }
    if strncmp(s, csymbol, strlen(csymbol)) == 0 {
        s = s.add(strlen(csymbol));
    }
    while isspace(*s as c_uchar as c_int) != 0 {
        s = s.add(1);
    }

    #[cfg(CASHDEBUG)]
    printf!("cashin- string is '%s'\n", s);

    /* a leading minus or paren signifies a negative number */
    /* again, better heuristics needed */
    /* XXX - doesn't properly check for balanced parens - djmc */
    if strncmp(s, nsymbol, strlen(nsymbol)) == 0 {
        sgn = -1;
        s = s.add(strlen(nsymbol));
    } else if *s == b'(' as c_char {
        sgn = -1;
        s = s.add(1);
    } else if strncmp(s, psymbol, strlen(psymbol)) == 0 {
        s = s.add(strlen(psymbol));
    }

    #[cfg(CASHDEBUG)]
    printf!("cashin- string is '%s'\n", s);

    /* allow whitespace and currency symbol after the sign, too */
    while isspace(*s as c_uchar as c_int) != 0 {
        s = s.add(1);
    }
    if strncmp(s, csymbol, strlen(csymbol)) == 0 {
        s = s.add(strlen(csymbol));
    }
    while isspace(*s as c_uchar as c_int) != 0 {
        s = s.add(1);
    }

    #[cfg(CASHDEBUG)]
    printf!("cashin- string is '%s'\n", s);

    /*
     * We accumulate the absolute amount in "value" and then apply the sign at
     * the end.  (The sign can appear before or after the digits, so it would
     * be more complicated to do otherwise.)  Because of the larger range of
     * negative signed integers, we build "value" in the negative and then
     * flip the sign at the end, catching most-negative-number overflow if
     * necessary.
     */

    while *s != 0 {
        /*
         * We look for digits as long as we have found less than the required
         * number of decimal places.
         */
        if isdigit(*s as c_uchar as c_int) != 0 && (!seen_dot || dec < fpoint as Cash) {
            /* char - '0' is computed in int and stored into the int8 */
            let digit: int8 = (*s as c_int - b'0' as c_int) as int8;

            if pg_mul_s64_overflow(value, 10, &raw mut value)
                || pg_sub_s64_overflow(value, digit as int64, &raw mut value)
            {
                ereturn!(
                    escontext,
                    0 as Datum,
                    errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                    errmsg!(
                        "value \"%s\" is out of range for type %s",
                        str,
                        c"money".as_ptr()
                    )
                );
            }

            if seen_dot {
                dec += 1;
            }
        }
        /* decimal point? then start counting fractions... */
        else if *s == dsymbol && !seen_dot {
            seen_dot = true;
        }
        /* ignore if "thousands" separator, else we're done */
        else if strncmp(s, ssymbol, strlen(ssymbol)) == 0 {
            /* ssymbol is never empty, so strlen(ssymbol) - 1 does not wrap */
            s = s.add(strlen(ssymbol) - 1);
        } else {
            break;
        }
        s = s.add(1);
    }

    /* round off if there's another digit */
    if isdigit(*s as c_uchar as c_int) != 0 && *s >= b'5' as c_char {
        /* remember we build the value in the negative */
        if pg_sub_s64_overflow(value, 1, &raw mut value) {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                errmsg!(
                    "value \"%s\" is out of range for type %s",
                    str,
                    c"money".as_ptr()
                )
            );
        }
    }

    /* adjust for less than required decimal places */
    while dec < fpoint as Cash {
        if pg_mul_s64_overflow(value, 10, &raw mut value) {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                errmsg!(
                    "value \"%s\" is out of range for type %s",
                    str,
                    c"money".as_ptr()
                )
            );
        }
        dec += 1;
    }

    /*
     * should only be trailing digits followed by whitespace, right paren,
     * trailing sign, and/or trailing currency symbol
     */
    while isdigit(*s as c_uchar as c_int) != 0 {
        s = s.add(1);
    }

    while *s != 0 {
        if isspace(*s as c_uchar as c_int) != 0 || *s == b')' as c_char {
            s = s.add(1);
        } else if strncmp(s, nsymbol, strlen(nsymbol)) == 0 {
            sgn = -1;
            s = s.add(strlen(nsymbol));
        } else if strncmp(s, psymbol, strlen(psymbol)) == 0 {
            s = s.add(strlen(psymbol));
        } else if strncmp(s, csymbol, strlen(csymbol)) == 0 {
            s = s.add(strlen(csymbol));
        } else {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!(
                    "invalid input syntax for type %s: \"%s\"",
                    c"money".as_ptr(),
                    str
                )
            );
        }
    }

    /*
     * If the value is supposed to be positive, flip the sign, but check for
     * the most negative number.
     */
    if sgn > 0 {
        if value == PG_INT64_MIN {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                errmsg!(
                    "value \"%s\" is out of range for type %s",
                    str,
                    c"money".as_ptr()
                )
            );
        }
        result = value.wrapping_neg();
    } else {
        result = value;
    }

    #[cfg(CASHDEBUG)]
    printf!("cashin- result is %lld\n", result);

    CashGetDatum(result)
}

/*
 * cash_out()
 * Function to convert cash to a dollars and cents representation, using
 * the lc_monetary locale's formatting.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_out(fcinfo: FunctionCallInfo) -> Datum {
    let value: Cash = PG_GETARG_CASH(fcinfo, 0);
    let mut uvalue: uint64;
    let result: *mut c_char;
    let mut buf: [c_char; 128] = [0; 128];
    let mut bufptr: *mut c_char;
    let mut digit_pos: c_int;
    let mut points: c_int;
    let mut mon_group: c_int;
    let dsymbol: c_char;
    let ssymbol: *const c_char;
    let csymbol: *const c_char;
    let signsymbol: *const c_char;
    let sign_posn: c_char;
    let cs_precedes: c_char;
    let sep_by_space: c_char;
    let lconvert: *mut lconv = PGLC_localeconv();

    /* see comments about frac_digits in cash_in() */
    points = (*lconvert).frac_digits as c_int;
    if points < 0 || points > 10 {
        points = 2; /* best guess in this case, I think */
    }

    /*
     * As with frac_digits, must apply a range check to mon_grouping to avoid
     * being fooled by variant CHAR_MAX values.
     */
    mon_group = *(*lconvert).mon_grouping as c_int;
    if mon_group <= 0 || mon_group > 6 {
        mon_group = 3;
    }

    /* we restrict dsymbol to be a single byte, but not the other symbols */
    if *(*lconvert).mon_decimal_point != b'\0' as c_char
        && *(*lconvert).mon_decimal_point.add(1) == b'\0' as c_char
    {
        dsymbol = *(*lconvert).mon_decimal_point;
    } else {
        dsymbol = b'.' as c_char;
    }
    if *(*lconvert).mon_thousands_sep != b'\0' as c_char {
        ssymbol = (*lconvert).mon_thousands_sep;
    } else {
        /* ssymbol should not equal dsymbol */
        ssymbol = if dsymbol != b',' as c_char {
            c",".as_ptr()
        } else {
            c".".as_ptr()
        };
    }
    csymbol = if *(*lconvert).currency_symbol != b'\0' as c_char {
        (*lconvert).currency_symbol
    } else {
        c"$".as_ptr()
    };

    if value < 0 {
        /* set up formatting data */
        signsymbol = if *(*lconvert).negative_sign != b'\0' as c_char {
            (*lconvert).negative_sign
        } else {
            c"-".as_ptr()
        };
        sign_posn = (*lconvert).n_sign_posn;
        cs_precedes = (*lconvert).n_cs_precedes;
        sep_by_space = (*lconvert).n_sep_by_space;
    } else {
        signsymbol = (*lconvert).positive_sign;
        sign_posn = (*lconvert).p_sign_posn;
        cs_precedes = (*lconvert).p_cs_precedes;
        sep_by_space = (*lconvert).p_sep_by_space;
    }

    /* make the amount positive for digit-reconstruction loop */
    uvalue = pg_abs_s64(value);

    /* we build the digits+decimal-point+sep string right-to-left in buf[] */
    bufptr = (&raw mut buf)
        .cast::<c_char>()
        .add(size_of::<[c_char; 128]>() - 1);
    *bufptr = b'\0' as c_char;

    /*
     * Generate digits till there are no non-zero digits left and we emitted
     * at least one to the left of the decimal point.  digit_pos is the
     * current digit position, with zero as the digit just left of the decimal
     * point, increasing to the right.
     */
    digit_pos = points;
    loop {
        if points != 0 && digit_pos == 0 {
            /* insert decimal point, but not if value cannot be fractional */
            bufptr = bufptr.sub(1);
            *bufptr = dsymbol;
        } else if digit_pos < 0 && (digit_pos % mon_group) == 0 {
            /* insert thousands sep, but only to left of radix point */
            bufptr = bufptr.sub(strlen(ssymbol));
            memcpy(
                bufptr as *mut c_void,
                ssymbol as *const c_void,
                strlen(ssymbol),
            );
        }

        /* uint64 + int is computed in uint64 and stored into the char */
        bufptr = bufptr.sub(1);
        *bufptr = ((uvalue % 10) + b'0' as uint64) as c_char;
        uvalue /= 10;
        digit_pos -= 1;
        if !(uvalue != 0 || digit_pos >= 0) {
            break;
        }
    }

    /*----------
     * Now, attach currency symbol and sign symbol in the correct order.
     *
     * The POSIX spec defines these values controlling this code:
     *
     * p/n_sign_posn:
     *	0	Parentheses enclose the quantity and the currency_symbol.
     *	1	The sign string precedes the quantity and the currency_symbol.
     *	2	The sign string succeeds the quantity and the currency_symbol.
     *	3	The sign string precedes the currency_symbol.
     *	4	The sign string succeeds the currency_symbol.
     *
     * p/n_cs_precedes: 0 means currency symbol after value, else before it.
     *
     * p/n_sep_by_space:
     *	0	No <space> separates the currency symbol and value.
     *	1	If the currency symbol and sign string are adjacent, a <space>
     *		separates them from the value; otherwise, a <space> separates
     *		the currency symbol from the value.
     *	2	If the currency symbol and sign string are adjacent, a <space>
     *		separates them; otherwise, a <space> separates the sign string
     *		from the value.
     *----------
     */
    /*
     * In the C, "case 1:" and "default:" share the second arm; here that arm
     * is the last one, so that it can be the wildcard.
     */
    match sign_posn {
        0 => {
            if cs_precedes != 0 {
                result = psprintf!(
                    "(%s%s%s)",
                    csymbol,
                    if sep_by_space == 1 {
                        c" ".as_ptr()
                    } else {
                        c"".as_ptr()
                    },
                    bufptr
                );
            } else {
                result = psprintf!(
                    "(%s%s%s)",
                    bufptr,
                    if sep_by_space == 1 {
                        c" ".as_ptr()
                    } else {
                        c"".as_ptr()
                    },
                    csymbol
                );
            }
        }
        2 => {
            if cs_precedes != 0 {
                result = psprintf!(
                    "%s%s%s%s%s",
                    csymbol,
                    if sep_by_space == 1 {
                        c" ".as_ptr()
                    } else {
                        c"".as_ptr()
                    },
                    bufptr,
                    if sep_by_space == 2 {
                        c" ".as_ptr()
                    } else {
                        c"".as_ptr()
                    },
                    signsymbol
                );
            } else {
                result = psprintf!(
                    "%s%s%s%s%s",
                    bufptr,
                    if sep_by_space == 1 {
                        c" ".as_ptr()
                    } else {
                        c"".as_ptr()
                    },
                    csymbol,
                    if sep_by_space == 2 {
                        c" ".as_ptr()
                    } else {
                        c"".as_ptr()
                    },
                    signsymbol
                );
            }
        }
        3 => {
            if cs_precedes != 0 {
                result = psprintf!(
                    "%s%s%s%s%s",
                    signsymbol,
                    if sep_by_space == 2 {
                        c" ".as_ptr()
                    } else {
                        c"".as_ptr()
                    },
                    csymbol,
                    if sep_by_space == 1 {
                        c" ".as_ptr()
                    } else {
                        c"".as_ptr()
                    },
                    bufptr
                );
            } else {
                result = psprintf!(
                    "%s%s%s%s%s",
                    bufptr,
                    if sep_by_space == 1 {
                        c" ".as_ptr()
                    } else {
                        c"".as_ptr()
                    },
                    signsymbol,
                    if sep_by_space == 2 {
                        c" ".as_ptr()
                    } else {
                        c"".as_ptr()
                    },
                    csymbol
                );
            }
        }
        4 => {
            if cs_precedes != 0 {
                result = psprintf!(
                    "%s%s%s%s%s",
                    csymbol,
                    if sep_by_space == 2 {
                        c" ".as_ptr()
                    } else {
                        c"".as_ptr()
                    },
                    signsymbol,
                    if sep_by_space == 1 {
                        c" ".as_ptr()
                    } else {
                        c"".as_ptr()
                    },
                    bufptr
                );
            } else {
                result = psprintf!(
                    "%s%s%s%s%s",
                    bufptr,
                    if sep_by_space == 1 {
                        c" ".as_ptr()
                    } else {
                        c"".as_ptr()
                    },
                    csymbol,
                    if sep_by_space == 2 {
                        c" ".as_ptr()
                    } else {
                        c"".as_ptr()
                    },
                    signsymbol
                );
            }
        }
        /* case 1: default: */
        _ => {
            if cs_precedes != 0 {
                result = psprintf!(
                    "%s%s%s%s%s",
                    signsymbol,
                    if sep_by_space == 2 {
                        c" ".as_ptr()
                    } else {
                        c"".as_ptr()
                    },
                    csymbol,
                    if sep_by_space == 1 {
                        c" ".as_ptr()
                    } else {
                        c"".as_ptr()
                    },
                    bufptr
                );
            } else {
                result = psprintf!(
                    "%s%s%s%s%s",
                    signsymbol,
                    if sep_by_space == 2 {
                        c" ".as_ptr()
                    } else {
                        c"".as_ptr()
                    },
                    bufptr,
                    if sep_by_space == 1 {
                        c" ".as_ptr()
                    } else {
                        c"".as_ptr()
                    },
                    csymbol
                );
            }
        }
    }

    CStringGetDatum(result)
}

/*
 *		cash_recv			- converts external binary format to cash
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_recv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;

    CashGetDatum(pq_getmsgint64(buf) as Cash)
}

/*
 *		cash_send			- converts cash to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_send(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Cash = PG_GETARG_CASH(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendint64(buf.as_mut_ptr(), arg1 as uint64);
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*
 * Comparison functions
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_eq(fcinfo: FunctionCallInfo) -> Datum {
    let c1: Cash = PG_GETARG_CASH(fcinfo, 0);
    let c2: Cash = PG_GETARG_CASH(fcinfo, 1);

    BoolGetDatum(c1 == c2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_ne(fcinfo: FunctionCallInfo) -> Datum {
    let c1: Cash = PG_GETARG_CASH(fcinfo, 0);
    let c2: Cash = PG_GETARG_CASH(fcinfo, 1);

    BoolGetDatum(c1 != c2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_lt(fcinfo: FunctionCallInfo) -> Datum {
    let c1: Cash = PG_GETARG_CASH(fcinfo, 0);
    let c2: Cash = PG_GETARG_CASH(fcinfo, 1);

    BoolGetDatum(c1 < c2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_le(fcinfo: FunctionCallInfo) -> Datum {
    let c1: Cash = PG_GETARG_CASH(fcinfo, 0);
    let c2: Cash = PG_GETARG_CASH(fcinfo, 1);

    BoolGetDatum(c1 <= c2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_gt(fcinfo: FunctionCallInfo) -> Datum {
    let c1: Cash = PG_GETARG_CASH(fcinfo, 0);
    let c2: Cash = PG_GETARG_CASH(fcinfo, 1);

    BoolGetDatum(c1 > c2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_ge(fcinfo: FunctionCallInfo) -> Datum {
    let c1: Cash = PG_GETARG_CASH(fcinfo, 0);
    let c2: Cash = PG_GETARG_CASH(fcinfo, 1);

    BoolGetDatum(c1 >= c2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_cmp(fcinfo: FunctionCallInfo) -> Datum {
    let c1: Cash = PG_GETARG_CASH(fcinfo, 0);
    let c2: Cash = PG_GETARG_CASH(fcinfo, 1);

    if c1 > c2 {
        Int32GetDatum(1)
    } else if c1 == c2 {
        Int32GetDatum(0)
    } else {
        Int32GetDatum(-1)
    }
}

/*
 * cash_pl()
 * Add two cash values.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_pl(fcinfo: FunctionCallInfo) -> Datum {
    let c1: Cash = PG_GETARG_CASH(fcinfo, 0);
    let c2: Cash = PG_GETARG_CASH(fcinfo, 1);

    CashGetDatum(cash_pl_cash(c1, c2))
}

/*
 * cash_mi()
 * Subtract two cash values.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_mi(fcinfo: FunctionCallInfo) -> Datum {
    let c1: Cash = PG_GETARG_CASH(fcinfo, 0);
    let c2: Cash = PG_GETARG_CASH(fcinfo, 1);

    CashGetDatum(cash_mi_cash(c1, c2))
}

/*
 * cash_div_cash()
 * Divide cash by cash, returning float8.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_div_cash(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(cash_div_cash);
    let dividend: Cash = PG_GETARG_CASH(fcinfo, 0);
    let divisor: Cash = PG_GETARG_CASH(fcinfo, 1);
    let quotient: float8;

    if divisor == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DIVISION_BY_ZERO),
            errmsg!("division by zero")
        );
    }

    quotient = dividend as float8 / divisor as float8;
    Float8GetDatum(quotient)
}

/*
 * cash_mul_flt8()
 * Multiply cash by float8.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_mul_flt8(fcinfo: FunctionCallInfo) -> Datum {
    let c: Cash = PG_GETARG_CASH(fcinfo, 0);
    let f: float8 = PG_GETARG_FLOAT8(fcinfo, 1);

    CashGetDatum(cash_mul_float8(c, f))
}

/*
 * flt8_mul_cash()
 * Multiply float8 by cash.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn flt8_mul_cash(fcinfo: FunctionCallInfo) -> Datum {
    let f: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let c: Cash = PG_GETARG_CASH(fcinfo, 1);

    CashGetDatum(cash_mul_float8(c, f))
}

/*
 * cash_div_flt8()
 * Divide cash by float8.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_div_flt8(fcinfo: FunctionCallInfo) -> Datum {
    let c: Cash = PG_GETARG_CASH(fcinfo, 0);
    let f: float8 = PG_GETARG_FLOAT8(fcinfo, 1);

    CashGetDatum(cash_div_float8(c, f))
}

/*
 * cash_mul_flt4()
 * Multiply cash by float4.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_mul_flt4(fcinfo: FunctionCallInfo) -> Datum {
    let c: Cash = PG_GETARG_CASH(fcinfo, 0);
    let f: float4 = PG_GETARG_FLOAT4(fcinfo, 1);

    CashGetDatum(cash_mul_float8(c, f as float8))
}

/*
 * flt4_mul_cash()
 * Multiply float4 by cash.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn flt4_mul_cash(fcinfo: FunctionCallInfo) -> Datum {
    let f: float4 = PG_GETARG_FLOAT4(fcinfo, 0);
    let c: Cash = PG_GETARG_CASH(fcinfo, 1);

    CashGetDatum(cash_mul_float8(c, f as float8))
}

/*
 * cash_div_flt4()
 * Divide cash by float4.
 *
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_div_flt4(fcinfo: FunctionCallInfo) -> Datum {
    let c: Cash = PG_GETARG_CASH(fcinfo, 0);
    let f: float4 = PG_GETARG_FLOAT4(fcinfo, 1);

    CashGetDatum(cash_div_float8(c, f as float8))
}

/*
 * cash_mul_int8()
 * Multiply cash by int8.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_mul_int8(fcinfo: FunctionCallInfo) -> Datum {
    let c: Cash = PG_GETARG_CASH(fcinfo, 0);
    let i: int64 = PG_GETARG_INT64(fcinfo, 1);

    CashGetDatum(cash_mul_int64(c, i))
}

/*
 * int8_mul_cash()
 * Multiply int8 by cash.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8_mul_cash(fcinfo: FunctionCallInfo) -> Datum {
    let i: int64 = PG_GETARG_INT64(fcinfo, 0);
    let c: Cash = PG_GETARG_CASH(fcinfo, 1);

    CashGetDatum(cash_mul_int64(c, i))
}

/*
 * cash_div_int8()
 * Divide cash by 8-byte integer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_div_int8(fcinfo: FunctionCallInfo) -> Datum {
    let c: Cash = PG_GETARG_CASH(fcinfo, 0);
    let i: int64 = PG_GETARG_INT64(fcinfo, 1);

    CashGetDatum(cash_div_int64(c, i))
}

/*
 * cash_mul_int4()
 * Multiply cash by int4.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_mul_int4(fcinfo: FunctionCallInfo) -> Datum {
    let c: Cash = PG_GETARG_CASH(fcinfo, 0);
    let i: int32 = PG_GETARG_INT32(fcinfo, 1);

    CashGetDatum(cash_mul_int64(c, i as int64))
}

/*
 * int4_mul_cash()
 * Multiply int4 by cash.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4_mul_cash(fcinfo: FunctionCallInfo) -> Datum {
    let i: int32 = PG_GETARG_INT32(fcinfo, 0);
    let c: Cash = PG_GETARG_CASH(fcinfo, 1);

    CashGetDatum(cash_mul_int64(c, i as int64))
}

/*
 * cash_div_int4()
 * Divide cash by 4-byte integer.
 *
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_div_int4(fcinfo: FunctionCallInfo) -> Datum {
    let c: Cash = PG_GETARG_CASH(fcinfo, 0);
    let i: int32 = PG_GETARG_INT32(fcinfo, 1);

    CashGetDatum(cash_div_int64(c, i as int64))
}

/*
 * cash_mul_int2()
 * Multiply cash by int2.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_mul_int2(fcinfo: FunctionCallInfo) -> Datum {
    let c: Cash = PG_GETARG_CASH(fcinfo, 0);
    let s: int16 = PG_GETARG_INT16(fcinfo, 1);

    CashGetDatum(cash_mul_int64(c, s as int64))
}

/*
 * int2_mul_cash()
 * Multiply int2 by cash.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2_mul_cash(fcinfo: FunctionCallInfo) -> Datum {
    let s: int16 = PG_GETARG_INT16(fcinfo, 0);
    let c: Cash = PG_GETARG_CASH(fcinfo, 1);

    CashGetDatum(cash_mul_int64(c, s as int64))
}

/*
 * cash_div_int2()
 * Divide cash by int2.
 *
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_div_int2(fcinfo: FunctionCallInfo) -> Datum {
    let c: Cash = PG_GETARG_CASH(fcinfo, 0);
    let s: int16 = PG_GETARG_INT16(fcinfo, 1);

    CashGetDatum(cash_div_int64(c, s as int64))
}

/*
 * cashlarger()
 * Return larger of two cash values.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cashlarger(fcinfo: FunctionCallInfo) -> Datum {
    let c1: Cash = PG_GETARG_CASH(fcinfo, 0);
    let c2: Cash = PG_GETARG_CASH(fcinfo, 1);
    let result: Cash;

    result = if c1 > c2 { c1 } else { c2 };

    CashGetDatum(result)
}

/*
 * cashsmaller()
 * Return smaller of two cash values.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cashsmaller(fcinfo: FunctionCallInfo) -> Datum {
    let c1: Cash = PG_GETARG_CASH(fcinfo, 0);
    let c2: Cash = PG_GETARG_CASH(fcinfo, 1);
    let result: Cash;

    result = if c1 < c2 { c1 } else { c2 };

    CashGetDatum(result)
}

/*
 * cash_words()
 * This converts an int4 as well but to a representation using words
 * Obviously way North American centric - sorry
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_words(fcinfo: FunctionCallInfo) -> Datum {
    let mut value: Cash = PG_GETARG_CASH(fcinfo, 0);
    let val: uint64;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let res: *mut text;
    let dollars: Cash;
    let m0: Cash;
    let m1: Cash;
    let m2: Cash;
    let m3: Cash;
    let m4: Cash;
    let m5: Cash;
    let m6: Cash;

    initStringInfo(buf.as_mut_ptr());

    /* work with positive numbers */
    if value < 0 {
        /* -fwrapv: the most negative value stays itself */
        value = value.wrapping_neg();
        appendStringInfoString(buf.as_mut_ptr(), c"minus ".as_ptr());
    }

    /* Now treat as unsigned, to avoid trouble at INT_MIN */
    val = value as uint64;

    /*
     * uint64 with int64 (INT64CONST) or int operands is computed in uint64;
     * the results are stored into the int64 Cash variables.
     */
    dollars = (val / 100) as Cash;
    m0 = (val % 100) as Cash; /* cents */
    m1 = ((val / 100) % 1000) as Cash; /* hundreds */
    m2 = ((val / 100000) % 1000) as Cash; /* thousands */
    m3 = ((val / 100000000) % 1000) as Cash; /* millions */
    m4 = ((val / 100000000000) % 1000) as Cash; /* billions */
    m5 = ((val / 100000000000000) % 1000) as Cash; /* trillions */
    m6 = ((val / 100000000000000000) % 1000) as Cash; /* quadrillions */

    if m6 != 0 {
        append_num_word(buf.as_mut_ptr(), m6);
        appendStringInfoString(buf.as_mut_ptr(), c" quadrillion ".as_ptr());
    }

    if m5 != 0 {
        append_num_word(buf.as_mut_ptr(), m5);
        appendStringInfoString(buf.as_mut_ptr(), c" trillion ".as_ptr());
    }

    if m4 != 0 {
        append_num_word(buf.as_mut_ptr(), m4);
        appendStringInfoString(buf.as_mut_ptr(), c" billion ".as_ptr());
    }

    if m3 != 0 {
        append_num_word(buf.as_mut_ptr(), m3);
        appendStringInfoString(buf.as_mut_ptr(), c" million ".as_ptr());
    }

    if m2 != 0 {
        append_num_word(buf.as_mut_ptr(), m2);
        appendStringInfoString(buf.as_mut_ptr(), c" thousand ".as_ptr());
    }

    if m1 != 0 {
        append_num_word(buf.as_mut_ptr(), m1);
    }

    if dollars == 0 {
        appendStringInfoString(buf.as_mut_ptr(), c"zero".as_ptr());
    }

    appendStringInfoString(
        buf.as_mut_ptr(),
        if dollars == 1 {
            c" dollar and ".as_ptr()
        } else {
            c" dollars and ".as_ptr()
        },
    );
    append_num_word(buf.as_mut_ptr(), m0);
    appendStringInfoString(
        buf.as_mut_ptr(),
        if m0 == 1 {
            c" cent".as_ptr()
        } else {
            c" cents".as_ptr()
        },
    );

    /* capitalize output */
    *(*buf.as_mut_ptr()).data = pg_ascii_toupper(*(*buf.as_mut_ptr()).data as c_uchar) as c_char;

    /* return as text datum */
    res = cstring_to_text_with_len((*buf.as_mut_ptr()).data, (*buf.as_mut_ptr()).len);
    pfree((*buf.as_mut_ptr()).data as *mut c_void);
    PointerGetDatum(res)
}

/*
 * cash_numeric()
 * Convert cash to numeric.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cash_numeric(fcinfo: FunctionCallInfo) -> Datum {
    let money: Cash = PG_GETARG_CASH(fcinfo, 0);
    let mut result: Datum;
    let mut fpoint: c_int;
    let lconvert: *mut lconv = PGLC_localeconv();

    /* see comments about frac_digits in cash_in() */
    fpoint = (*lconvert).frac_digits as c_int;
    if fpoint < 0 || fpoint > 10 {
        fpoint = 2;
    }

    /* convert the integral money value to numeric */
    result = NumericGetDatum(int64_to_numeric(money));

    /* scale appropriately, if needed */
    if fpoint > 0 {
        let mut scale: int64;
        let mut i: c_int;
        let mut numeric_scale: Datum;
        let quotient: Datum;

        /* compute required scale factor */
        scale = 1;
        i = 0;
        while i < fpoint {
            scale *= 10;
            i += 1;
        }
        numeric_scale = NumericGetDatum(int64_to_numeric(scale));

        /*
         * Given integral inputs approaching INT64_MAX, select_div_scale()
         * might choose a result scale of zero, causing loss of fractional
         * digits in the quotient.  We can ensure an exact result by setting
         * the dscale of either input to be at least as large as the desired
         * result scale.  numeric_round() will do that for us.
         */
        numeric_scale = DirectFunctionCall2(numeric_round, numeric_scale, Int32GetDatum(fpoint));

        /* Now we can safely divide ... */
        quotient = DirectFunctionCall2(numeric_div, result, numeric_scale);

        /* ... and forcibly round to exactly the intended number of digits */
        result = DirectFunctionCall2(numeric_round, quotient, Int32GetDatum(fpoint));
    }

    result
}

/*
 * numeric_cash()
 * Convert numeric to cash.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn numeric_cash(fcinfo: FunctionCallInfo) -> Datum {
    let mut amount: Numeric = PG_GETARG_NUMERIC(fcinfo, 0);
    let result: Cash;
    let mut fpoint: c_int;
    let mut scale: int64;
    let mut i: c_int;
    let numeric_scale: Numeric;
    let lconvert: *mut lconv = PGLC_localeconv();

    /* see comments about frac_digits in cash_in() */
    fpoint = (*lconvert).frac_digits as c_int;
    if fpoint < 0 || fpoint > 10 {
        fpoint = 2;
    }

    /* compute required scale factor */
    scale = 1;
    i = 0;
    while i < fpoint {
        scale *= 10;
        i += 1;
    }

    /* multiply the input amount by scale factor */
    numeric_scale = int64_to_numeric(scale);

    amount = numeric_mul_safe(amount, numeric_scale, (*fcinfo).context);
    if unlikely(SOFT_ERROR_OCCURRED((*fcinfo).context)) {
        PG_RETURN_NULL!(fcinfo);
    }

    /* note that numeric_int8 will round to nearest integer for us */
    result = numeric_int8_safe(amount, (*fcinfo).context);
    if unlikely(SOFT_ERROR_OCCURRED((*fcinfo).context)) {
        PG_RETURN_NULL!(fcinfo);
    }

    CashGetDatum(result)
}

/*
 * int4_cash()
 * Convert int4 (int) to cash
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4_cash(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int4_cash);
    let amount: int32 = PG_GETARG_INT32(fcinfo, 0);
    let mut result: Cash = 0;
    let mut fpoint: c_int;
    let mut scale: int64;
    let mut i: c_int;
    let lconvert: *mut lconv = PGLC_localeconv();

    /* see comments about frac_digits in cash_in() */
    fpoint = (*lconvert).frac_digits as c_int;
    if fpoint < 0 || fpoint > 10 {
        fpoint = 2;
    }

    /* compute required scale factor */
    scale = 1;
    i = 0;
    while i < fpoint {
        scale *= 10;
        i += 1;
    }

    /* compute amount * scale, checking for overflow */
    if unlikely(pg_mul_s64_overflow(amount as int64, scale, &raw mut result)) {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }

    CashGetDatum(result)
}

/*
 * int8_cash()
 * Convert int8 (bigint) to cash
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8_cash(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int8_cash);
    let amount: int64 = PG_GETARG_INT64(fcinfo, 0);
    let mut result: Cash = 0;
    let mut fpoint: c_int;
    let mut scale: int64;
    let mut i: c_int;
    let lconvert: *mut lconv = PGLC_localeconv();

    /* see comments about frac_digits in cash_in() */
    fpoint = (*lconvert).frac_digits as c_int;
    if fpoint < 0 || fpoint > 10 {
        fpoint = 2;
    }

    /* compute required scale factor */
    scale = 1;
    i = 0;
    while i < fpoint {
        scale *= 10;
        i += 1;
    }

    /* compute amount * scale, checking for overflow */
    if unlikely(pg_mul_s64_overflow(amount, scale, &raw mut result)) {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }

    CashGetDatum(result)
}
