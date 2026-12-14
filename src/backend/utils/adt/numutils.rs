/*-------------------------------------------------------------------------
 *
 * numutils.rs
 *	  utility functions for I/O of built-in numeric types.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/numutils.rs
 *
 * Ported from numutils.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_ulong, c_void};
use core::ptr::null_mut;

use pg_sys::libc::{
    ERANGE, ULONG_MAX, errno, isdigit, isspace, isxdigit, memcpy, memmove, memset, strtoul,
};
use pg_sys::*;

pg_check_decl!(pg_strtoint16(_));
pg_check_decl!(pg_strtoint16_safe(_, _));
pg_check_decl!(pg_strtoint32(_));
pg_check_decl!(pg_strtoint32_safe(_, _));
pg_check_decl!(pg_strtoint64(_));
pg_check_decl!(pg_strtoint64_safe(_, _));
pg_check_decl!(uint32in_subr(_, _, _, _));
pg_check_decl!(uint64in_subr(_, _, _, _));
pg_check_decl!(pg_itoa(_, _));
pg_check_decl!(pg_ultoa_n(_, _));
pg_check_decl!(pg_ltoa(_, _));
pg_check_decl!(pg_ulltoa_n(_, _));
pg_check_decl!(pg_lltoa(_, _));
pg_check_decl!(pg_ultostr_zeropad(_, _, _));
pg_check_decl!(pg_ultostr(_, _));

/*
 * The bytes of a string literal as an array of char, whose signedness
 * differs by platform.  Used to initialize DIGIT_TABLE.
 */
const fn c_chars<const N: usize>(b: &[u8; N]) -> [c_char; N] {
    let mut out: [c_char; N] = [0; N];
    let mut i: usize = 0;

    while i < N {
        out[i] = b[i] as c_char;
        i += 1;
    }
    out
}

/*
 * A table of all two-digit numbers. This is used to speed up decimal digit
 * generation by copying pairs of digits into the final output.
 *
 * The C initializes a char[200] with a 200-character literal, so the
 * literal's terminating NUL is not part of the array.
 */
static DIGIT_TABLE: [c_char; 200] = c_chars(
    b"00010203040506070809\
      10111213141516171819\
      20212223242526272829\
      30313233343536373839\
      40414243444546474849\
      50515253545556575859\
      60616263646566676869\
      70717273747576777879\
      80818283848586878889\
      90919293949596979899",
);

/*
 * Adapted from http://graphics.stanford.edu/~seander/bithacks.html#IntegerLog10
 */
#[inline(always)]
unsafe fn decimalLength32(v: uint32) -> c_int {
    let t: c_int;
    static PowersOfTen: [uint32; 10] = [
        1, 10, 100, 1000, 10000, 100000, 1000000, 10000000, 100000000, 1000000000,
    ];

    /*
     * Compute base-10 logarithm by dividing the base-2 logarithm by a
     * good-enough approximation of the base-2 logarithm of 10
     */
    t = (pg_leftmost_one_pos32(v) + 1) * 1233 / 4096;
    /* t is at most 32 * 1233 / 4096 = 9 */
    t + (v >= PowersOfTen[t as usize]) as c_int
}

#[inline(always)]
unsafe fn decimalLength64(v: uint64) -> c_int {
    let t: c_int;
    static PowersOfTen: [uint64; 20] = [
        UINT64CONST(1),
        UINT64CONST(10),
        UINT64CONST(100),
        UINT64CONST(1000),
        UINT64CONST(10000),
        UINT64CONST(100000),
        UINT64CONST(1000000),
        UINT64CONST(10000000),
        UINT64CONST(100000000),
        UINT64CONST(1000000000),
        UINT64CONST(10000000000),
        UINT64CONST(100000000000),
        UINT64CONST(1000000000000),
        UINT64CONST(10000000000000),
        UINT64CONST(100000000000000),
        UINT64CONST(1000000000000000),
        UINT64CONST(10000000000000000),
        UINT64CONST(100000000000000000),
        UINT64CONST(1000000000000000000),
        UINT64CONST(10000000000000000000),
    ];

    /*
     * Compute base-10 logarithm by dividing the base-2 logarithm by a
     * good-enough approximation of the base-2 logarithm of 10
     */
    t = (pg_leftmost_one_pos64(v) + 1) * 1233 / 4096;
    /* t is at most 64 * 1233 / 4096 = 19 */
    t + (v >= PowersOfTen[t as usize]) as c_int
}

static hexlookup: [int8; 128] = [
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, //
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, //
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, //
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, -1, -1, -1, -1, -1, -1, //
    -1, 10, 11, 12, 13, 14, 15, -1, -1, -1, -1, -1, -1, -1, -1, -1, //
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, //
    -1, 10, 11, 12, 13, 14, 15, -1, -1, -1, -1, -1, -1, -1, -1, -1, //
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, //
];

/*
 * Convert input string to a signed 16 bit integer.  Input strings may be
 * expressed in base-10, hexadecimal, octal, or binary format, all of which
 * can be prefixed by an optional sign character, either '+' (the default) or
 * '-' for negative numbers.  Hex strings are recognized by the digits being
 * prefixed by 0x or 0X while octal strings are recognized by the 0o or 0O
 * prefix.  The binary representation is recognized by the 0b or 0B prefix.
 *
 * Allows any number of leading or trailing whitespace characters.  Digits may
 * optionally be separated by a single underscore character.  These can only
 * come between digits and not before or after the digits.  Underscores have
 * no effect on the return value and are supported only to assist in improving
 * the human readability of the input strings.
 *
 * pg_strtoint16() will throw ereport() upon bad input format or overflow;
 * while pg_strtoint16_safe() instead returns such complaints in *escontext,
 * if it's an ErrorSaveContext.
 *
 * NB: Accumulate input as an unsigned number, to deal with two's complement
 * representation of the most negative number, which can't be represented as a
 * signed positive number.
 *
 * tmp is a uint16, so the C promotes it to int in each comparison and in
 * each step of the accumulation, whose result the assignment truncates back
 * to uint16.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strtoint16(s: *const c_char) -> int16 {
    pg_strtoint16_safe(s, null_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strtoint16_safe(s: *const c_char, escontext: *mut Node) -> int16 {
    pg_func!(pg_strtoint16_safe);
    let mut ptr: *const c_char = s;
    let firstdigit: *const c_char;
    #[allow(unused_assignments)] /* the C's initializer of tmp is never read */
    let mut tmp: uint16 = 0;
    let mut neg: bool = false;
    let mut digit: c_uchar;
    let mut result: int16 = 0;

    /*
     * The C jumps forward to three labels: "slow" from the fast path, and
     * "out_of_range" and "invalid_syntax" from both paths.  Each label is
     * the end of a labelled block below; leaving the block with "break" is
     * the goto.
     */
    'invalid_syntax: {
        'out_of_range: {
            'slow: {
                /*
                 * The majority of cases are likely to be base-10 digits without any
                 * underscore separator characters.  We'll first try to parse the string
                 * with the assumption that's the case and only fallback on a slower
                 * implementation which handles hex, octal and binary strings and
                 * underscores if the fastpath version cannot parse the string.
                 */

                /* leave it up to the slow path to look for leading spaces */

                if *ptr == b'-' as c_char {
                    ptr = ptr.add(1);
                    neg = true;
                }

                /* a leading '+' is uncommon so leave that for the slow path */

                /* process the first digit */
                /* computed in int, truncated by the assignment */
                digit = (*ptr as c_int - b'0' as c_int) as c_uchar;

                /*
                 * Exploit unsigned arithmetic to save having to check both the upper and
                 * lower bounds of the digit.
                 */
                if likely(digit < 10) {
                    ptr = ptr.add(1);
                    tmp = digit as uint16;
                } else {
                    /* we need at least one digit */
                    break 'slow;
                }

                /* process remaining digits */
                loop {
                    digit = (*ptr as c_int - b'0' as c_int) as c_uchar;

                    if digit >= 10 {
                        break;
                    }

                    ptr = ptr.add(1);

                    if unlikely((tmp as c_int) > -(PG_INT16_MIN / 10)) {
                        break 'out_of_range;
                    }

                    tmp = (tmp as c_int).wrapping_mul(10).wrapping_add(digit as c_int) as uint16;
                }

                /* when the string does not end in a digit, let the slow path handle it */
                if unlikely(*ptr != b'\0' as c_char) {
                    break 'slow;
                }

                if neg {
                    if unlikely(pg_neg_u16_overflow(tmp, &raw mut result)) {
                        break 'out_of_range;
                    }
                    return result;
                }

                if unlikely((tmp as c_int) > PG_INT16_MAX) {
                    break 'out_of_range;
                }

                return tmp as int16;
            }

            /* slow: */
            tmp = 0;
            ptr = s;
            /* no need to reset neg */

            /* skip leading spaces */
            while isspace(*ptr as c_uchar as c_int) != 0 {
                ptr = ptr.add(1);
            }

            /* handle sign */
            if *ptr == b'-' as c_char {
                ptr = ptr.add(1);
                neg = true;
            } else if *ptr == b'+' as c_char {
                ptr = ptr.add(1);
            }

            /* process digits */
            if *ptr.add(0) == b'0' as c_char
                && (*ptr.add(1) == b'x' as c_char || *ptr.add(1) == b'X' as c_char)
            {
                ptr = ptr.add(2);
                firstdigit = ptr;

                loop {
                    if isxdigit(*ptr as c_uchar as c_int) != 0 {
                        if unlikely((tmp as c_int) > -(PG_INT16_MIN / 16)) {
                            break 'out_of_range;
                        }

                        /*
                         * hexlookup[(unsigned char) *ptr++]: the index is not
                         * checked against the table's 128 entries, as in the
                         * C; isxdigit() has just accepted the byte.
                         */
                        tmp =
                            (tmp as c_int).wrapping_mul(16).wrapping_add(
                                *hexlookup.as_ptr().add(*ptr as c_uchar as usize) as c_int,
                            ) as uint16;
                        ptr = ptr.add(1);
                    } else if *ptr == b'_' as c_char {
                        /* underscore must be followed by more digits */
                        ptr = ptr.add(1);
                        if *ptr == b'\0' as c_char || isxdigit(*ptr as c_uchar as c_int) == 0 {
                            break 'invalid_syntax;
                        }
                    } else {
                        break;
                    }
                }
            } else if *ptr.add(0) == b'0' as c_char
                && (*ptr.add(1) == b'o' as c_char || *ptr.add(1) == b'O' as c_char)
            {
                ptr = ptr.add(2);
                firstdigit = ptr;

                loop {
                    if *ptr >= b'0' as c_char && *ptr <= b'7' as c_char {
                        if unlikely((tmp as c_int) > -(PG_INT16_MIN / 8)) {
                            break 'out_of_range;
                        }

                        tmp = (tmp as c_int)
                            .wrapping_mul(8)
                            .wrapping_add(*ptr as c_int - b'0' as c_int)
                            as uint16;
                        ptr = ptr.add(1);
                    } else if *ptr == b'_' as c_char {
                        /* underscore must be followed by more digits */
                        ptr = ptr.add(1);
                        if *ptr == b'\0' as c_char || *ptr < b'0' as c_char || *ptr > b'7' as c_char
                        {
                            break 'invalid_syntax;
                        }
                    } else {
                        break;
                    }
                }
            } else if *ptr.add(0) == b'0' as c_char
                && (*ptr.add(1) == b'b' as c_char || *ptr.add(1) == b'B' as c_char)
            {
                ptr = ptr.add(2);
                firstdigit = ptr;

                loop {
                    if *ptr >= b'0' as c_char && *ptr <= b'1' as c_char {
                        if unlikely((tmp as c_int) > -(PG_INT16_MIN / 2)) {
                            break 'out_of_range;
                        }

                        tmp = (tmp as c_int)
                            .wrapping_mul(2)
                            .wrapping_add(*ptr as c_int - b'0' as c_int)
                            as uint16;
                        ptr = ptr.add(1);
                    } else if *ptr == b'_' as c_char {
                        /* underscore must be followed by more digits */
                        ptr = ptr.add(1);
                        if *ptr == b'\0' as c_char || *ptr < b'0' as c_char || *ptr > b'1' as c_char
                        {
                            break 'invalid_syntax;
                        }
                    } else {
                        break;
                    }
                }
            } else {
                firstdigit = ptr;

                loop {
                    if *ptr >= b'0' as c_char && *ptr <= b'9' as c_char {
                        if unlikely((tmp as c_int) > -(PG_INT16_MIN / 10)) {
                            break 'out_of_range;
                        }

                        tmp = (tmp as c_int)
                            .wrapping_mul(10)
                            .wrapping_add(*ptr as c_int - b'0' as c_int)
                            as uint16;
                        ptr = ptr.add(1);
                    } else if *ptr == b'_' as c_char {
                        /* underscore may not be first */
                        if unlikely(ptr == firstdigit) {
                            break 'invalid_syntax;
                        }
                        /* and it must be followed by more digits */
                        ptr = ptr.add(1);
                        if *ptr == b'\0' as c_char || isdigit(*ptr as c_uchar as c_int) == 0 {
                            break 'invalid_syntax;
                        }
                    } else {
                        break;
                    }
                }
            }

            /* require at least one digit */
            if unlikely(ptr == firstdigit) {
                break 'invalid_syntax;
            }

            /* allow trailing whitespace, but not other trailing chars */
            while isspace(*ptr as c_uchar as c_int) != 0 {
                ptr = ptr.add(1);
            }

            if unlikely(*ptr != b'\0' as c_char) {
                break 'invalid_syntax;
            }

            if neg {
                if unlikely(pg_neg_u16_overflow(tmp, &raw mut result)) {
                    break 'out_of_range;
                }
                return result;
            }

            if (tmp as c_int) > PG_INT16_MAX {
                break 'out_of_range;
            }

            return tmp as int16;
        }

        /* out_of_range: */
        ereturn!(
            escontext,
            0,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("value \"%s\" is out of range for type %s", s, c"smallint")
        );
    }

    /* invalid_syntax: */
    ereturn!(
        escontext,
        0,
        errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
        errmsg!("invalid input syntax for type %s: \"%s\"", c"smallint", s)
    );
}

/*
 * Convert input string to a signed 32 bit integer.  Input strings may be
 * expressed in base-10, hexadecimal, octal, or binary format, all of which
 * can be prefixed by an optional sign character, either '+' (the default) or
 * '-' for negative numbers.  Hex strings are recognized by the digits being
 * prefixed by 0x or 0X while octal strings are recognized by the 0o or 0O
 * prefix.  The binary representation is recognized by the 0b or 0B prefix.
 *
 * Allows any number of leading or trailing whitespace characters.  Digits may
 * optionally be separated by a single underscore character.  These can only
 * come between digits and not before or after the digits.  Underscores have
 * no effect on the return value and are supported only to assist in improving
 * the human readability of the input strings.
 *
 * pg_strtoint32() will throw ereport() upon bad input format or overflow;
 * while pg_strtoint32_safe() instead returns such complaints in *escontext,
 * if it's an ErrorSaveContext.
 *
 * NB: Accumulate input as an unsigned number, to deal with two's complement
 * representation of the most negative number, which can't be represented as a
 * signed positive number.
 *
 * tmp is a uint32: the C converts the int limits and int digit values to
 * uint32 in each comparison and step of the accumulation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strtoint32(s: *const c_char) -> int32 {
    pg_strtoint32_safe(s, null_mut())
}

/*
 * PERF: pg_strtoint32_safe() is 19.0's function in two parts.  This one
 * is its fast path (an optional '-', then only decimal digits, in range)
 * with nothing to save on the stack; every other string, valid or not, goes
 * to pg_strtoint32_safe_full(), which is 19.0's whole function, fast path
 * included, and parses the string again from its first byte.  The fast path
 * has no side effect, so the result, the error and its message are 19.0's.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strtoint32_safe(s: *const c_char, escontext: *mut Node) -> int32 {
    let mut ptr: *const u8 = s as *const u8;
    let neg: bool = *ptr == b'-';

    if neg {
        ptr = ptr.add(1);
    }
    let mut digit: u8 = (*ptr).wrapping_sub(b'0');
    if likely(digit < 10) {
        let mut tmp: uint32 = digit as uint32;

        ptr = ptr.add(1);
        loop {
            digit = (*ptr).wrapping_sub(b'0');
            if digit >= 10 {
                break;
            }
            ptr = ptr.add(1);
            if unlikely(tmp > (-(PG_INT32_MIN / 10)) as uint32) {
                return pg_strtoint32_safe_full(s, escontext);
            }
            tmp = tmp.wrapping_mul(10).wrapping_add(digit as uint32);
        }
        if likely(*ptr == 0) {
            if neg {
                /* as pg_neg_u32_overflow() */
                if tmp <= (PG_INT32_MAX as uint32).wrapping_add(1) {
                    return (0 as uint32).wrapping_sub(tmp) as int32;
                }
            } else if tmp <= PG_INT32_MAX as uint32 {
                return tmp as int32;
            }
        }
    }
    pg_strtoint32_safe_full(s, escontext)
}

#[inline(never)]
#[cold]
unsafe fn pg_strtoint32_safe_full(s: *const c_char, escontext: *mut Node) -> int32 {
    pg_func!(pg_strtoint32_safe);
    let mut ptr: *const c_char = s;
    let firstdigit: *const c_char;
    #[allow(unused_assignments)] /* the C's initializer of tmp is never read */
    let mut tmp: uint32 = 0;
    let mut neg: bool = false;
    let mut digit: c_uchar;
    let mut result: int32 = 0;

    /*
     * The C jumps forward to three labels: "slow" from the fast path, and
     * "out_of_range" and "invalid_syntax" from both paths.  Each label is
     * the end of a labelled block below; leaving the block with "break" is
     * the goto.
     */
    'invalid_syntax: {
        'out_of_range: {
            'slow: {
                /*
                 * The majority of cases are likely to be base-10 digits without any
                 * underscore separator characters.  We'll first try to parse the string
                 * with the assumption that's the case and only fallback on a slower
                 * implementation which handles hex, octal and binary strings and
                 * underscores if the fastpath version cannot parse the string.
                 */

                /* leave it up to the slow path to look for leading spaces */

                if *ptr == b'-' as c_char {
                    ptr = ptr.add(1);
                    neg = true;
                }

                /* a leading '+' is uncommon so leave that for the slow path */

                /* process the first digit */
                /* computed in int, truncated by the assignment */
                digit = (*ptr as c_int - b'0' as c_int) as c_uchar;

                /*
                 * Exploit unsigned arithmetic to save having to check both the upper and
                 * lower bounds of the digit.
                 */
                if likely(digit < 10) {
                    ptr = ptr.add(1);
                    tmp = digit as uint32;
                } else {
                    /* we need at least one digit */
                    break 'slow;
                }

                /* process remaining digits */
                loop {
                    digit = (*ptr as c_int - b'0' as c_int) as c_uchar;

                    if digit >= 10 {
                        break;
                    }

                    ptr = ptr.add(1);

                    if unlikely(tmp > (-(PG_INT32_MIN / 10)) as uint32) {
                        break 'out_of_range;
                    }

                    tmp = tmp.wrapping_mul(10).wrapping_add(digit as uint32);
                }

                /* when the string does not end in a digit, let the slow path handle it */
                if unlikely(*ptr != b'\0' as c_char) {
                    break 'slow;
                }

                if neg {
                    if unlikely(pg_neg_u32_overflow(tmp, &raw mut result)) {
                        break 'out_of_range;
                    }
                    return result;
                }

                if unlikely(tmp > PG_INT32_MAX as uint32) {
                    break 'out_of_range;
                }

                return tmp as int32;
            }

            /* slow: */
            tmp = 0;
            ptr = s;
            /* no need to reset neg */

            /* skip leading spaces */
            while isspace(*ptr as c_uchar as c_int) != 0 {
                ptr = ptr.add(1);
            }

            /* handle sign */
            if *ptr == b'-' as c_char {
                ptr = ptr.add(1);
                neg = true;
            } else if *ptr == b'+' as c_char {
                ptr = ptr.add(1);
            }

            /* process digits */
            if *ptr.add(0) == b'0' as c_char
                && (*ptr.add(1) == b'x' as c_char || *ptr.add(1) == b'X' as c_char)
            {
                ptr = ptr.add(2);
                firstdigit = ptr;

                loop {
                    if isxdigit(*ptr as c_uchar as c_int) != 0 {
                        if unlikely(tmp > (-(PG_INT32_MIN / 16)) as uint32) {
                            break 'out_of_range;
                        }

                        /*
                         * hexlookup[(unsigned char) *ptr++]: the index is not
                         * checked against the table's 128 entries, as in the
                         * C; isxdigit() has just accepted the byte.
                         */
                        tmp =
                            tmp.wrapping_mul(16)
                                .wrapping_add(*hexlookup.as_ptr().add(*ptr as c_uchar as usize)
                                    as c_int
                                    as uint32);
                        ptr = ptr.add(1);
                    } else if *ptr == b'_' as c_char {
                        /* underscore must be followed by more digits */
                        ptr = ptr.add(1);
                        if *ptr == b'\0' as c_char || isxdigit(*ptr as c_uchar as c_int) == 0 {
                            break 'invalid_syntax;
                        }
                    } else {
                        break;
                    }
                }
            } else if *ptr.add(0) == b'0' as c_char
                && (*ptr.add(1) == b'o' as c_char || *ptr.add(1) == b'O' as c_char)
            {
                ptr = ptr.add(2);
                firstdigit = ptr;

                loop {
                    if *ptr >= b'0' as c_char && *ptr <= b'7' as c_char {
                        if unlikely(tmp > (-(PG_INT32_MIN / 8)) as uint32) {
                            break 'out_of_range;
                        }

                        tmp = tmp
                            .wrapping_mul(8)
                            .wrapping_add((*ptr as c_int - b'0' as c_int) as uint32);
                        ptr = ptr.add(1);
                    } else if *ptr == b'_' as c_char {
                        /* underscore must be followed by more digits */
                        ptr = ptr.add(1);
                        if *ptr == b'\0' as c_char || *ptr < b'0' as c_char || *ptr > b'7' as c_char
                        {
                            break 'invalid_syntax;
                        }
                    } else {
                        break;
                    }
                }
            } else if *ptr.add(0) == b'0' as c_char
                && (*ptr.add(1) == b'b' as c_char || *ptr.add(1) == b'B' as c_char)
            {
                ptr = ptr.add(2);
                firstdigit = ptr;

                loop {
                    if *ptr >= b'0' as c_char && *ptr <= b'1' as c_char {
                        if unlikely(tmp > (-(PG_INT32_MIN / 2)) as uint32) {
                            break 'out_of_range;
                        }

                        tmp = tmp
                            .wrapping_mul(2)
                            .wrapping_add((*ptr as c_int - b'0' as c_int) as uint32);
                        ptr = ptr.add(1);
                    } else if *ptr == b'_' as c_char {
                        /* underscore must be followed by more digits */
                        ptr = ptr.add(1);
                        if *ptr == b'\0' as c_char || *ptr < b'0' as c_char || *ptr > b'1' as c_char
                        {
                            break 'invalid_syntax;
                        }
                    } else {
                        break;
                    }
                }
            } else {
                firstdigit = ptr;

                loop {
                    if *ptr >= b'0' as c_char && *ptr <= b'9' as c_char {
                        if unlikely(tmp > (-(PG_INT32_MIN / 10)) as uint32) {
                            break 'out_of_range;
                        }

                        tmp = tmp
                            .wrapping_mul(10)
                            .wrapping_add((*ptr as c_int - b'0' as c_int) as uint32);
                        ptr = ptr.add(1);
                    } else if *ptr == b'_' as c_char {
                        /* underscore may not be first */
                        if unlikely(ptr == firstdigit) {
                            break 'invalid_syntax;
                        }
                        /* and it must be followed by more digits */
                        ptr = ptr.add(1);
                        if *ptr == b'\0' as c_char || isdigit(*ptr as c_uchar as c_int) == 0 {
                            break 'invalid_syntax;
                        }
                    } else {
                        break;
                    }
                }
            }

            /* require at least one digit */
            if unlikely(ptr == firstdigit) {
                break 'invalid_syntax;
            }

            /* allow trailing whitespace, but not other trailing chars */
            while isspace(*ptr as c_uchar as c_int) != 0 {
                ptr = ptr.add(1);
            }

            if unlikely(*ptr != b'\0' as c_char) {
                break 'invalid_syntax;
            }

            if neg {
                if unlikely(pg_neg_u32_overflow(tmp, &raw mut result)) {
                    break 'out_of_range;
                }
                return result;
            }

            if tmp > PG_INT32_MAX as uint32 {
                break 'out_of_range;
            }

            return tmp as int32;
        }

        /* out_of_range: */
        ereturn!(
            escontext,
            0,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("value \"%s\" is out of range for type %s", s, c"integer")
        );
    }

    /* invalid_syntax: */
    ereturn!(
        escontext,
        0,
        errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
        errmsg!("invalid input syntax for type %s: \"%s\"", c"integer", s)
    );
}

/*
 * Convert input string to a signed 64 bit integer.  Input strings may be
 * expressed in base-10, hexadecimal, octal, or binary format, all of which
 * can be prefixed by an optional sign character, either '+' (the default) or
 * '-' for negative numbers.  Hex strings are recognized by the digits being
 * prefixed by 0x or 0X while octal strings are recognized by the 0o or 0O
 * prefix.  The binary representation is recognized by the 0b or 0B prefix.
 *
 * Allows any number of leading or trailing whitespace characters.  Digits may
 * optionally be separated by a single underscore character.  These can only
 * come between digits and not before or after the digits.  Underscores have
 * no effect on the return value and are supported only to assist in improving
 * the human readability of the input strings.
 *
 * pg_strtoint64() will throw ereport() upon bad input format or overflow;
 * while pg_strtoint64_safe() instead returns such complaints in *escontext,
 * if it's an ErrorSaveContext.
 *
 * NB: Accumulate input as an unsigned number, to deal with two's complement
 * representation of the most negative number, which can't be represented as a
 * signed positive number.
 *
 * tmp is a uint64: the C converts the int64 limits and int digit values to
 * uint64 in each comparison and step of the accumulation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strtoint64(s: *const c_char) -> int64 {
    pg_strtoint64_safe(s, null_mut())
}

/*
 * PERF: pg_strtoint64_safe() is 19.0's function in two parts.  This one
 * is its fast path (an optional '-', then only decimal digits, in range)
 * with nothing to save on the stack; every other string, valid or not, goes
 * to pg_strtoint64_safe_full(), which is 19.0's whole function, fast path
 * included, and parses the string again from its first byte.  The fast path
 * has no side effect, so the result, the error and its message are 19.0's.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strtoint64_safe(s: *const c_char, escontext: *mut Node) -> int64 {
    let mut ptr: *const u8 = s as *const u8;
    let neg: bool = *ptr == b'-';

    if neg {
        ptr = ptr.add(1);
    }
    let mut digit: u8 = (*ptr).wrapping_sub(b'0');
    if likely(digit < 10) {
        let mut tmp: uint64 = digit as uint64;

        ptr = ptr.add(1);
        loop {
            digit = (*ptr).wrapping_sub(b'0');
            if digit >= 10 {
                break;
            }
            ptr = ptr.add(1);
            if unlikely(tmp > (-(PG_INT64_MIN / 10)) as uint64) {
                return pg_strtoint64_safe_full(s, escontext);
            }
            tmp = tmp.wrapping_mul(10).wrapping_add(digit as uint64);
        }
        if likely(*ptr == 0) {
            if neg {
                /* as pg_neg_u64_overflow() */
                if tmp <= (PG_INT64_MAX as uint64).wrapping_add(1) {
                    return (0 as uint64).wrapping_sub(tmp) as int64;
                }
            } else if tmp <= PG_INT64_MAX as uint64 {
                return tmp as int64;
            }
        }
    }
    pg_strtoint64_safe_full(s, escontext)
}

#[inline(never)]
#[cold]
unsafe fn pg_strtoint64_safe_full(s: *const c_char, escontext: *mut Node) -> int64 {
    pg_func!(pg_strtoint64_safe);
    let mut ptr: *const c_char = s;
    let firstdigit: *const c_char;
    #[allow(unused_assignments)] /* the C's initializer of tmp is never read */
    let mut tmp: uint64 = 0;
    let mut neg: bool = false;
    let mut digit: c_uchar;
    let mut result: int64 = 0;

    /*
     * The C jumps forward to three labels: "slow" from the fast path, and
     * "out_of_range" and "invalid_syntax" from both paths.  Each label is
     * the end of a labelled block below; leaving the block with "break" is
     * the goto.
     */
    'invalid_syntax: {
        'out_of_range: {
            'slow: {
                /*
                 * The majority of cases are likely to be base-10 digits without any
                 * underscore separator characters.  We'll first try to parse the string
                 * with the assumption that's the case and only fallback on a slower
                 * implementation which handles hex, octal and binary strings and
                 * underscores if the fastpath version cannot parse the string.
                 */

                /* leave it up to the slow path to look for leading spaces */

                if *ptr == b'-' as c_char {
                    ptr = ptr.add(1);
                    neg = true;
                }

                /* a leading '+' is uncommon so leave that for the slow path */

                /* process the first digit */
                /* computed in int, truncated by the assignment */
                digit = (*ptr as c_int - b'0' as c_int) as c_uchar;

                /*
                 * Exploit unsigned arithmetic to save having to check both the upper and
                 * lower bounds of the digit.
                 */
                if likely(digit < 10) {
                    ptr = ptr.add(1);
                    tmp = digit as uint64;
                } else {
                    /* we need at least one digit */
                    break 'slow;
                }

                /* process remaining digits */
                loop {
                    digit = (*ptr as c_int - b'0' as c_int) as c_uchar;

                    if digit >= 10 {
                        break;
                    }

                    ptr = ptr.add(1);

                    if unlikely(tmp > (-(PG_INT64_MIN / 10)) as uint64) {
                        break 'out_of_range;
                    }

                    tmp = tmp.wrapping_mul(10).wrapping_add(digit as uint64);
                }

                /* when the string does not end in a digit, let the slow path handle it */
                if unlikely(*ptr != b'\0' as c_char) {
                    break 'slow;
                }

                if neg {
                    if unlikely(pg_neg_u64_overflow(tmp, &raw mut result)) {
                        break 'out_of_range;
                    }
                    return result;
                }

                if unlikely(tmp > PG_INT64_MAX as uint64) {
                    break 'out_of_range;
                }

                return tmp as int64;
            }

            /* slow: */
            tmp = 0;
            ptr = s;
            /* no need to reset neg */

            /* skip leading spaces */
            while isspace(*ptr as c_uchar as c_int) != 0 {
                ptr = ptr.add(1);
            }

            /* handle sign */
            if *ptr == b'-' as c_char {
                ptr = ptr.add(1);
                neg = true;
            } else if *ptr == b'+' as c_char {
                ptr = ptr.add(1);
            }

            /* process digits */
            if *ptr.add(0) == b'0' as c_char
                && (*ptr.add(1) == b'x' as c_char || *ptr.add(1) == b'X' as c_char)
            {
                ptr = ptr.add(2);
                firstdigit = ptr;

                loop {
                    if isxdigit(*ptr as c_uchar as c_int) != 0 {
                        if unlikely(tmp > (-(PG_INT64_MIN / 16)) as uint64) {
                            break 'out_of_range;
                        }

                        /*
                         * hexlookup[(unsigned char) *ptr++]: the index is not
                         * checked against the table's 128 entries, as in the
                         * C; isxdigit() has just accepted the byte.
                         */
                        tmp =
                            tmp.wrapping_mul(16)
                                .wrapping_add(*hexlookup.as_ptr().add(*ptr as c_uchar as usize)
                                    as c_int
                                    as uint64);
                        ptr = ptr.add(1);
                    } else if *ptr == b'_' as c_char {
                        /* underscore must be followed by more digits */
                        ptr = ptr.add(1);
                        if *ptr == b'\0' as c_char || isxdigit(*ptr as c_uchar as c_int) == 0 {
                            break 'invalid_syntax;
                        }
                    } else {
                        break;
                    }
                }
            } else if *ptr.add(0) == b'0' as c_char
                && (*ptr.add(1) == b'o' as c_char || *ptr.add(1) == b'O' as c_char)
            {
                ptr = ptr.add(2);
                firstdigit = ptr;

                loop {
                    if *ptr >= b'0' as c_char && *ptr <= b'7' as c_char {
                        if unlikely(tmp > (-(PG_INT64_MIN / 8)) as uint64) {
                            break 'out_of_range;
                        }

                        tmp = tmp
                            .wrapping_mul(8)
                            .wrapping_add((*ptr as c_int - b'0' as c_int) as uint64);
                        ptr = ptr.add(1);
                    } else if *ptr == b'_' as c_char {
                        /* underscore must be followed by more digits */
                        ptr = ptr.add(1);
                        if *ptr == b'\0' as c_char || *ptr < b'0' as c_char || *ptr > b'7' as c_char
                        {
                            break 'invalid_syntax;
                        }
                    } else {
                        break;
                    }
                }
            } else if *ptr.add(0) == b'0' as c_char
                && (*ptr.add(1) == b'b' as c_char || *ptr.add(1) == b'B' as c_char)
            {
                ptr = ptr.add(2);
                firstdigit = ptr;

                loop {
                    if *ptr >= b'0' as c_char && *ptr <= b'1' as c_char {
                        if unlikely(tmp > (-(PG_INT64_MIN / 2)) as uint64) {
                            break 'out_of_range;
                        }

                        tmp = tmp
                            .wrapping_mul(2)
                            .wrapping_add((*ptr as c_int - b'0' as c_int) as uint64);
                        ptr = ptr.add(1);
                    } else if *ptr == b'_' as c_char {
                        /* underscore must be followed by more digits */
                        ptr = ptr.add(1);
                        if *ptr == b'\0' as c_char || *ptr < b'0' as c_char || *ptr > b'1' as c_char
                        {
                            break 'invalid_syntax;
                        }
                    } else {
                        break;
                    }
                }
            } else {
                firstdigit = ptr;

                loop {
                    if *ptr >= b'0' as c_char && *ptr <= b'9' as c_char {
                        if unlikely(tmp > (-(PG_INT64_MIN / 10)) as uint64) {
                            break 'out_of_range;
                        }

                        tmp = tmp
                            .wrapping_mul(10)
                            .wrapping_add((*ptr as c_int - b'0' as c_int) as uint64);
                        ptr = ptr.add(1);
                    } else if *ptr == b'_' as c_char {
                        /* underscore may not be first */
                        if unlikely(ptr == firstdigit) {
                            break 'invalid_syntax;
                        }
                        /* and it must be followed by more digits */
                        ptr = ptr.add(1);
                        if *ptr == b'\0' as c_char || isdigit(*ptr as c_uchar as c_int) == 0 {
                            break 'invalid_syntax;
                        }
                    } else {
                        break;
                    }
                }
            }

            /* require at least one digit */
            if unlikely(ptr == firstdigit) {
                break 'invalid_syntax;
            }

            /* allow trailing whitespace, but not other trailing chars */
            while isspace(*ptr as c_uchar as c_int) != 0 {
                ptr = ptr.add(1);
            }

            if unlikely(*ptr != b'\0' as c_char) {
                break 'invalid_syntax;
            }

            if neg {
                if unlikely(pg_neg_u64_overflow(tmp, &raw mut result)) {
                    break 'out_of_range;
                }
                return result;
            }

            if tmp > PG_INT64_MAX as uint64 {
                break 'out_of_range;
            }

            return tmp as int64;
        }

        /* out_of_range: */
        ereturn!(
            escontext,
            0,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("value \"%s\" is out of range for type %s", s, c"bigint")
        );
    }

    /* invalid_syntax: */
    ereturn!(
        escontext,
        0,
        errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
        errmsg!("invalid input syntax for type %s: \"%s\"", c"bigint", s)
    );
}

/*
 * Convert input string to an unsigned 32 bit integer.
 *
 * Allows any number of leading or trailing whitespace characters.
 *
 * If endloc isn't NULL, store a pointer to the rest of the string there,
 * so that caller can parse the rest.  Otherwise, it's an error if anything
 * but whitespace follows.
 *
 * typname is what is reported in error messages.
 *
 * If escontext points to an ErrorSaveContext node, that is filled instead
 * of throwing an error; the caller must check SOFT_ERROR_OCCURRED()
 * to detect errors.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uint32in_subr(
    s: *const c_char,
    endloc: *mut *mut c_char,
    typname: *const c_char,
    escontext: *mut Node,
) -> uint32 {
    pg_func!(uint32in_subr);
    let result: uint32;
    let cvt: c_ulong;
    /* uninitialized in the C; strtoul() sets it */
    let mut endptr: *mut c_char = null_mut();

    *errno() = 0;
    cvt = strtoul(s, &raw mut endptr, 0);

    /*
     * strtoul() normally only sets ERANGE.  On some systems it may also set
     * EINVAL, which simply means it couldn't parse the input string.  Be sure
     * to report that the same way as the standard error indication (that
     * endptr == s).
     */
    if (*errno() != 0 && *errno() != ERANGE) || core::ptr::eq(endptr, s) {
        ereturn!(
            escontext,
            0,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("invalid input syntax for type %s: \"%s\"", typname, s)
        );
    }

    if *errno() == ERANGE {
        ereturn!(
            escontext,
            0,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("value \"%s\" is out of range for type %s", s, typname)
        );
    }

    if !endloc.is_null() {
        /* caller wants to deal with rest of string */
        *endloc = endptr;
    } else {
        /* allow only whitespace after number */
        while *endptr != 0 && isspace(*endptr as c_uchar as c_int) != 0 {
            endptr = endptr.add(1);
        }
        if *endptr != 0 {
            ereturn!(
                escontext,
                0,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("invalid input syntax for type %s: \"%s\"", typname, s)
            );
        }
    }

    result = cvt as uint32;

    /*
     * Cope with possibility that unsigned long is wider than uint32, in which
     * case strtoul will not raise an error for some values that are out of
     * the range of uint32.
     *
     * For backwards compatibility, we want to accept inputs that are given
     * with a minus sign, so allow the input value if it matches after either
     * signed or unsigned extension to long.
     *
     * To ensure consistent results on 32-bit and 64-bit platforms, make sure
     * the error message is the same as if strtoul() had returned ERANGE.
     */
    /* #if PG_UINT32_MAX != ULONG_MAX: a constant, so only one branch is compiled in */
    if PG_UINT32_MAX as c_ulong != ULONG_MAX
        && cvt != result as c_ulong
        && cvt != (result as c_int) as c_ulong
    {
        ereturn!(
            escontext,
            0,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("value \"%s\" is out of range for type %s", s, typname)
        );
    }

    result
}

/*
 * Convert input string to an unsigned 64 bit integer.
 *
 * Allows any number of leading or trailing whitespace characters.
 *
 * If endloc isn't NULL, store a pointer to the rest of the string there,
 * so that caller can parse the rest.  Otherwise, it's an error if anything
 * but whitespace follows.
 *
 * typname is what is reported in error messages.
 *
 * If escontext points to an ErrorSaveContext node, that is filled instead
 * of throwing an error; the caller must check SOFT_ERROR_OCCURRED()
 * to detect errors.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uint64in_subr(
    s: *const c_char,
    endloc: *mut *mut c_char,
    typname: *const c_char,
    escontext: *mut Node,
) -> uint64 {
    pg_func!(uint64in_subr);
    let result: uint64;
    /* uninitialized in the C; strtou64() sets it */
    let mut endptr: *mut c_char = null_mut();

    *errno() = 0;
    result = strtou64(s, &raw mut endptr, 0);

    /*
     * strtoul[l] normally only sets ERANGE.  On some systems it may also set
     * EINVAL, which simply means it couldn't parse the input string.  Be sure
     * to report that the same way as the standard error indication (that
     * endptr == s).
     */
    if (*errno() != 0 && *errno() != ERANGE) || core::ptr::eq(endptr, s) {
        ereturn!(
            escontext,
            0,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("invalid input syntax for type %s: \"%s\"", typname, s)
        );
    }

    if *errno() == ERANGE {
        ereturn!(
            escontext,
            0,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("value \"%s\" is out of range for type %s", s, typname)
        );
    }

    if !endloc.is_null() {
        /* caller wants to deal with rest of string */
        *endloc = endptr;
    } else {
        /* allow only whitespace after number */
        while *endptr != 0 && isspace(*endptr as c_uchar as c_int) != 0 {
            endptr = endptr.add(1);
        }
        if *endptr != 0 {
            ereturn!(
                escontext,
                0,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("invalid input syntax for type %s: \"%s\"", typname, s)
            );
        }
    }

    result
}

/*
 * pg_itoa: converts a signed 16-bit integer to its string representation
 * and returns strlen(a).
 *
 * Caller must ensure that 'a' points to enough memory to hold the result
 * (at least 7 bytes, counting a leading sign and trailing NUL).
 *
 * It doesn't seem worth implementing this separately.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_itoa(i: int16, a: *mut c_char) -> c_int {
    pg_ltoa(i as int32, a)
}

/*
 * pg_ultoa_n: converts an unsigned 32-bit integer to its string representation,
 * not NUL-terminated, and returns the length of that string representation
 *
 * Caller must ensure that 'a' points to enough memory to hold the result (at
 * least 10 bytes)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ultoa_n(mut value: uint32, a: *mut c_char) -> c_int {
    let olength: c_int;
    let mut i: c_int = 0;

    /* Degenerate case */
    if value == 0 {
        *a = b'0' as c_char;
        return 1;
    }

    olength = decimalLength32(value);

    /* Compute the result string. */
    while value >= 10000 {
        let c: uint32 = value.wrapping_sub(10000u32.wrapping_mul(value / 10000));
        let c0: uint32 = (c % 100) << 1;
        let c1: uint32 = (c / 100) << 1;

        let pos: *mut c_char = a.offset(olength as isize).offset(-(i as isize));

        value /= 10000;

        memcpy(
            pos.offset(-2) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(c0 as usize) as *const c_void,
            2,
        );
        memcpy(
            pos.offset(-4) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(c1 as usize) as *const c_void,
            2,
        );
        i += 4;
    }
    if value >= 100 {
        let c: uint32 = (value % 100) << 1;

        let pos: *mut c_char = a.offset(olength as isize).offset(-(i as isize));

        value /= 100;

        memcpy(
            pos.offset(-2) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(c as usize) as *const c_void,
            2,
        );
        i += 2;
    }
    if value >= 10 {
        let c: uint32 = value << 1;

        let pos: *mut c_char = a.offset(olength as isize).offset(-(i as isize));

        memcpy(
            pos.offset(-2) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(c as usize) as *const c_void,
            2,
        );
    } else {
        /* '0' is an int; the sum is computed in uint32 */
        *a = (b'0' as uint32).wrapping_add(value) as c_char;
    }

    olength
}

/*
 * pg_ltoa: converts a signed 32-bit integer to its string representation and
 * returns strlen(a).
 *
 * It is the caller's responsibility to ensure that a is at least 12 bytes long,
 * which is enough room to hold a minus sign, a maximally long int32, and the
 * above terminating NUL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ltoa(value: int32, a: *mut c_char) -> c_int {
    let mut uvalue: uint32 = value as uint32;
    let mut len: c_int = 0;

    if value < 0 {
        uvalue = 0u32.wrapping_sub(uvalue);
        *a.offset(len as isize) = b'-' as c_char;
        len += 1;
    }
    len += pg_ultoa_n(uvalue, a.offset(len as isize));
    *a.offset(len as isize) = b'\0' as c_char;
    len
}

/*
 * Get the decimal representation, not NUL-terminated, and return the length of
 * same.  Caller must ensure that a points to at least MAXINT8LEN bytes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ulltoa_n(mut value: uint64, a: *mut c_char) -> c_int {
    let olength: c_int;
    let mut i: c_int = 0;
    let mut value2: uint32;

    /* Degenerate case */
    if value == 0 {
        *a = b'0' as c_char;
        return 1;
    }

    olength = decimalLength64(value);

    /* Compute the result string. */
    while value >= 100000000 {
        let q: uint64 = value / 100000000;
        /* 100000000 is an int, converted to uint64 */
        let value3: uint32 = value.wrapping_sub(100000000u64.wrapping_mul(q)) as uint32;

        let c: uint32 = value3 % 10000;
        let d: uint32 = value3 / 10000;
        let c0: uint32 = (c % 100) << 1;
        let c1: uint32 = (c / 100) << 1;
        let d0: uint32 = (d % 100) << 1;
        let d1: uint32 = (d / 100) << 1;

        let pos: *mut c_char = a.offset(olength as isize).offset(-(i as isize));

        value = q;

        memcpy(
            pos.offset(-2) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(c0 as usize) as *const c_void,
            2,
        );
        memcpy(
            pos.offset(-4) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(c1 as usize) as *const c_void,
            2,
        );
        memcpy(
            pos.offset(-6) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(d0 as usize) as *const c_void,
            2,
        );
        memcpy(
            pos.offset(-8) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(d1 as usize) as *const c_void,
            2,
        );
        i += 8;
    }

    /* Switch to 32-bit for speed */
    value2 = value as uint32;

    if value2 >= 10000 {
        let c: uint32 = value2.wrapping_sub(10000u32.wrapping_mul(value2 / 10000));
        let c0: uint32 = (c % 100) << 1;
        let c1: uint32 = (c / 100) << 1;

        let pos: *mut c_char = a.offset(olength as isize).offset(-(i as isize));

        value2 /= 10000;

        memcpy(
            pos.offset(-2) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(c0 as usize) as *const c_void,
            2,
        );
        memcpy(
            pos.offset(-4) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(c1 as usize) as *const c_void,
            2,
        );
        i += 4;
    }
    if value2 >= 100 {
        let c: uint32 = (value2 % 100) << 1;
        let pos: *mut c_char = a.offset(olength as isize).offset(-(i as isize));

        value2 /= 100;

        memcpy(
            pos.offset(-2) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(c as usize) as *const c_void,
            2,
        );
        i += 2;
    }
    if value2 >= 10 {
        let c: uint32 = value2 << 1;
        let pos: *mut c_char = a.offset(olength as isize).offset(-(i as isize));

        memcpy(
            pos.offset(-2) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(c as usize) as *const c_void,
            2,
        );
    } else {
        /* '0' is an int; the sum is computed in uint32 */
        *a = (b'0' as uint32).wrapping_add(value2) as c_char;
    }

    olength
}

/*
 * pg_lltoa: converts a signed 64-bit integer to its string representation and
 * returns strlen(a).
 *
 * Caller must ensure that 'a' points to enough memory to hold the result
 * (at least MAXINT8LEN + 1 bytes, counting a leading sign and trailing NUL).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_lltoa(value: int64, a: *mut c_char) -> c_int {
    let mut uvalue: uint64 = value as uint64;
    let mut len: c_int = 0;

    if value < 0 {
        uvalue = 0u64.wrapping_sub(uvalue);
        *a.offset(len as isize) = b'-' as c_char;
        len += 1;
    }

    len += pg_ulltoa_n(uvalue, a.offset(len as isize));
    *a.offset(len as isize) = b'\0' as c_char;
    len
}

/*
 * pg_ultostr_zeropad
 *		Converts 'value' into a decimal string representation stored at 'str'.
 *		'minwidth' specifies the minimum width of the result; any extra space
 *		is filled up by prefixing the number with zeros.
 *
 * Returns the ending address of the string result (the last character written
 * plus 1).  Note that no NUL terminator is written.
 *
 * The intended use-case for this function is to build strings that contain
 * multiple individual numbers, for example:
 *
 *	str = pg_ultostr_zeropad(str, hours, 2);
 *	*str++ = ':';
 *	str = pg_ultostr_zeropad(str, mins, 2);
 *	*str++ = ':';
 *	str = pg_ultostr_zeropad(str, secs, 2);
 *	*str = '\0';
 *
 * Note: Caller must ensure that 'str' points to enough memory to hold the
 * result.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ultostr_zeropad(
    str: *mut c_char,
    value: uint32,
    minwidth: int32,
) -> *mut c_char {
    let len: c_int;

    Assert!(minwidth > 0);

    if value < 100 && minwidth == 2
    /* Short cut for common case */
    {
        memcpy(
            str as *mut c_void,
            DIGIT_TABLE.as_ptr().add(value.wrapping_mul(2) as usize) as *const c_void,
            2,
        );
        return str.add(2);
    }

    len = pg_ultoa_n(value, str);
    if len >= minwidth {
        return str.offset(len as isize);
    }

    /* len and minwidth - len are ints, converted to size_t */
    memmove(
        str.offset(minwidth as isize).offset(-(len as isize)) as *mut c_void,
        str as *const c_void,
        len as usize,
    );
    memset(
        str as *mut c_void,
        b'0' as c_int,
        minwidth.wrapping_sub(len) as usize,
    );
    str.offset(minwidth as isize)
}

/*
 * pg_ultostr
 *		Converts 'value' into a decimal string representation stored at 'str'.
 *
 * Returns the ending address of the string result (the last character written
 * plus 1).  Note that no NUL terminator is written.
 *
 * The intended use-case for this function is to build strings that contain
 * multiple individual numbers, for example:
 *
 *	str = pg_ultostr(str, a);
 *	*str++ = ' ';
 *	str = pg_ultostr(str, b);
 *	*str = '\0';
 *
 * Note: Caller must ensure that 'str' points to enough memory to hold the
 * result.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ultostr(str: *mut c_char, value: uint32) -> *mut c_char {
    let len: c_int = pg_ultoa_n(value, str);

    str.offset(len as isize)
}
