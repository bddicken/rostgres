/*-------------------------------------------------------------------------
 *
 * levenshtein.rs
 *	  Levenshtein distance implementation.
 *
 * Original author:  Joe Conway <mail@joeconway.com>
 *
 * This file is included by varlena.c twice, to provide matching code for (1)
 * Levenshtein distance with custom costings, and (2) Levenshtein distance with
 * custom costings and a "max" value above which exact distances are not
 * interesting.  Before the inclusion, we rely on the presence of the inline
 * functions rest_of_char_same() and levenshtein_result().
 *
 * Written based on a description of the algorithm by Michael Gilleland found
 * at http://www.merriampark.com/ld.htm.  Also looked at levenshtein.c in the
 * PHP 4.0.6 distribution for inspiration.  Configurable penalty costs
 * extension is introduced by Volkan YAZICI <volkan.yazici@gmail.com.
 *
 * Copyright (c) 2001-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	src/backend/utils/adt/levenshtein.rs
 *
 * Ported from levenshtein.c.
 *
 * Port notes.
 *
 * varlena.c includes levenshtein.c twice, the second time with
 * LEVENSHTEIN_LESS_EQUAL defined, so the C has one function body compiled
 * twice.  Here that body is levenshtein_internal(), generic over a const
 * bool of the same name; each #ifdef LEVENSHTEIN_LESS_EQUAL block is an
 * "if LEVENSHTEIN_LESS_EQUAL" block, and START_COLUMN and STOP_COLUMN are
 * local macros choosing between the variable and the constant as the C
 * #defines do.  varstr_levenshtein() and varstr_levenshtein_less_equal() are
 * the two instantiations, with the C signatures.
 *
 * varlena.c is still C and still defines both symbols, so they are not
 * exported from here (no #[no_mangle], no pg_check_decl!): that would be a
 * duplicate symbol.  They come into use when varlena.c is ported, which
 * should add the #[unsafe(no_mangle)] and pg_check_decl! lines.
 *
 * The two inline helpers that varlena.c defines before the inclusion,
 * rest_of_char_same() and levenshtein_result(), are carried over below as
 * private functions, so that this module stands on its own.  When varlena.c
 * is ported they can move there.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::*;

const MAX_LEVENSHTEIN_STRLEN: c_int = 255;

/*
 * Helper function for Levenshtein distance functions. Faster than memcmp(),
 * for this use case.
 *
 * (static inline in varlena.c)
 */
#[inline(always)]
unsafe fn rest_of_char_same(s1: *const c_char, s2: *const c_char, mut len: c_int) -> bool {
    while len > 0 {
        len -= 1;
        if *s1.offset(len as isize) != *s2.offset(len as isize) {
            return false;
        }
    }
    true
}

/*
 * Helper function for checking return value of Levenshtein distance functions.
 * We calculate it as an int64, but the distance functions return an int32.
 *
 * (static inline in varlena.c)
 */
#[inline(always)]
unsafe fn levenshtein_result(res: int64) -> c_int {
    pg_func!(levenshtein_result);
    if unlikely(res < PG_INT32_MIN as int64 || res > PG_INT32_MAX as int64) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("levenshtein distance out of range")
        );
    }
    res as c_int
}

/*
 * Calculates Levenshtein distance metric between supplied strings, which are
 * not necessarily null-terminated.
 *
 * source: source string, of length slen bytes.
 * target: target string, of length tlen bytes.
 * ins_c, del_c, sub_c: costs to charge for character insertion, deletion,
 *		and substitution respectively; (1, 1, 1) costs suffice for common
 *		cases, but your mileage may vary.
 * max_d: if provided and >= 0, maximum distance we care about; see below.
 * trusted: caller is trusted and need not obey MAX_LEVENSHTEIN_STRLEN.
 *
 * One way to compute Levenshtein distance is to incrementally construct
 * an (m+1)x(n+1) matrix where cell (i, j) represents the minimum number
 * of operations required to transform the first i characters of s into
 * the first j characters of t.  The last column of the final row is the
 * answer.
 *
 * We use that algorithm here with some modification.  In lieu of holding
 * the entire array in memory at once, we'll just use two arrays of size
 * m+1 for storing accumulated values. At each step one array represents
 * the "previous" row and one is the "current" row of the notional large
 * array.
 *
 * If max_d >= 0, we only need to provide an accurate answer when that answer
 * is less than or equal to max_d.  From any cell in the matrix, there is
 * theoretical "minimum residual distance" from that cell to the last column
 * of the final row.  This minimum residual distance is zero when the
 * untransformed portions of the strings are of equal length (because we might
 * get lucky and find all the remaining characters matching) and is otherwise
 * based on the minimum number of insertions or deletions needed to make them
 * equal length.  The residual distance grows as we move toward the upper
 * right or lower left corners of the matrix.  When the max_d bound is
 * usefully tight, we can use this property to avoid computing the entirety
 * of each row; instead, we maintain a start_column and stop_column that
 * identify the portion of the matrix close to the diagonal which can still
 * affect the final answer.
 */
#[allow(dead_code)] /* comes into use when varlena.c is ported */
pub unsafe extern "C" fn varstr_levenshtein(
    source: *const c_char,
    slen: c_int,
    target: *const c_char,
    tlen: c_int,
    ins_c: c_int,
    del_c: c_int,
    sub_c: c_int,
    trusted: bool,
) -> c_int {
    /* max_d is not a parameter of this variant; the body never reads it */
    levenshtein_internal::<false>(source, slen, target, tlen, ins_c, del_c, sub_c, -1, trusted)
}

#[allow(dead_code)] /* comes into use when varlena.c is ported */
pub unsafe extern "C" fn varstr_levenshtein_less_equal(
    source: *const c_char,
    slen: c_int,
    target: *const c_char,
    tlen: c_int,
    ins_c: c_int,
    del_c: c_int,
    sub_c: c_int,
    max_d: c_int,
    trusted: bool,
) -> c_int {
    levenshtein_internal::<true>(
        source, slen, target, tlen, ins_c, del_c, sub_c, max_d, trusted,
    )
}

/*
 * The body of levenshtein.c, as compiled without (false) or with (true)
 * LEVENSHTEIN_LESS_EQUAL defined.
 *
 * m and n are character counts of strings whose byte lengths are ints, so
 * arithmetic on them alone does not overflow.  Arithmetic involving the
 * caller's costs is in int64 and wraps, as the C's does under -fwrapv.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn levenshtein_internal<const LEVENSHTEIN_LESS_EQUAL: bool>(
    mut source: *const c_char,
    slen: c_int,
    target: *const c_char,
    tlen: c_int,
    ins_c: c_int,
    del_c: c_int,
    sub_c: c_int,
    mut max_d: c_int,
    trusted: bool,
) -> c_int {
    let mut m: c_int;
    let mut n: c_int;
    let mut prev: *mut int64;
    let mut curr: *mut int64;
    let mut s_char_len: *mut c_int = null_mut();
    let mut j: c_int;
    let mut y: *const c_char;
    let send: *const c_char = source.offset(slen as isize);
    let tend: *const c_char = target.offset(tlen as isize);
    let ins_c_64: int64 = ins_c as int64;
    let del_c_64: int64 = del_c as int64;
    let mut sub_c_64: int64 = sub_c as int64;

    /*
     * For varstr_levenshtein_less_equal, we have real variables called
     * start_column and stop_column; otherwise it's just short-hand for 0 and
     * m.
     */
    /* Read only when LEVENSHTEIN_LESS_EQUAL; zero otherwise. */
    let mut start_column: c_int = 0;
    let mut stop_column: c_int = 0;

    /*
     * #define START_COLUMN start_column / #define STOP_COLUMN stop_column
     * with LEVENSHTEIN_LESS_EQUAL, and 0 and m without.
     */
    macro_rules! START_COLUMN {
        () => {
            if LEVENSHTEIN_LESS_EQUAL {
                start_column
            } else {
                0
            }
        };
    }
    macro_rules! STOP_COLUMN {
        () => {
            if LEVENSHTEIN_LESS_EQUAL {
                stop_column
            } else {
                m
            }
        };
    }

    /* Convert string lengths (in bytes) to lengths in characters */
    m = pg_mbstrlen_with_len(source, slen);
    n = pg_mbstrlen_with_len(target, tlen);

    /*
     * We can transform an empty s into t with n insertions, or a non-empty t
     * into an empty s with m deletions.
     */
    if m == 0 {
        return levenshtein_result((n as int64).wrapping_mul(ins_c_64));
    }
    if n == 0 {
        return levenshtein_result((m as int64).wrapping_mul(del_c_64));
    }

    /*
     * For security concerns, restrict excessive CPU+RAM usage. (This
     * implementation uses O(m) memory and has O(mn) complexity.)  If
     * "trusted" is true, caller is responsible for not making excessive
     * requests, typically by using a small max_d along with strings that are
     * bounded, though not necessarily to MAX_LEVENSHTEIN_STRLEN exactly.
     */
    if !trusted && (m > MAX_LEVENSHTEIN_STRLEN || n > MAX_LEVENSHTEIN_STRLEN) {
        /* __func__ is the name of the variant being compiled */
        if LEVENSHTEIN_LESS_EQUAL {
            pg_func!(varstr_levenshtein_less_equal);
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "levenshtein argument exceeds maximum length of %d characters",
                    MAX_LEVENSHTEIN_STRLEN
                )
            );
        } else {
            pg_func!(varstr_levenshtein);
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "levenshtein argument exceeds maximum length of %d characters",
                    MAX_LEVENSHTEIN_STRLEN
                )
            );
        }
    }

    /* #ifdef LEVENSHTEIN_LESS_EQUAL */
    if LEVENSHTEIN_LESS_EQUAL {
        /* Initialize start and stop columns. */
        start_column = 0;
        stop_column = m + 1;

        /*
         * If max_d >= 0, determine whether the bound is impossibly tight.  If so,
         * return max_d + 1 immediately.  Otherwise, determine whether it's tight
         * enough to limit the computation we must perform.  If so, figure out
         * initial stop column.
         */
        if max_d >= 0 {
            let min_theo_d: int64; /* Theoretical minimum distance. */
            let max_theo_d: int64; /* Theoretical maximum distance. */
            let net_inserts: c_int = n - m;

            min_theo_d = if net_inserts < 0 {
                ((-net_inserts) as int64).wrapping_mul(del_c_64)
            } else {
                (net_inserts as int64).wrapping_mul(ins_c_64)
            };
            if min_theo_d > max_d as int64 {
                return levenshtein_result((max_d as int64) + 1);
            }
            if ins_c_64.wrapping_add(del_c_64) < sub_c_64 {
                sub_c_64 = ins_c_64.wrapping_add(del_c_64);
            }
            max_theo_d = min_theo_d.wrapping_add(sub_c_64.wrapping_mul(Min(m, n) as int64));
            if max_d as int64 >= max_theo_d {
                max_d = -1;
            } else if ins_c_64.wrapping_add(del_c_64) > 0 {
                /*
                 * Figure out how much of the first row of the notional matrix we
                 * need to fill in.  If the string is growing, the theoretical
                 * minimum distance already incorporates the cost of deleting the
                 * number of characters necessary to make the two strings equal in
                 * length.  Each additional deletion forces another insertion, so
                 * the best-case total cost increases by ins_c + del_c. If the
                 * string is shrinking, the minimum theoretical cost assumes no
                 * excess deletions; that is, we're starting no further right than
                 * column n - m.  If we do start further right, the best-case
                 * total cost increases by ins_c + del_c for each move right.
                 */
                let slack_d: int64 = (max_d as int64).wrapping_sub(min_theo_d);
                let best_column: c_int = if net_inserts < 0 { -net_inserts } else { 0 };
                let tmp: int64;

                /* the divisor is positive, so the division cannot overflow */
                tmp = (best_column as int64)
                    .wrapping_add(slack_d / ins_c_64.wrapping_add(del_c_64))
                    .wrapping_add(1);
                /* Min(int64, int) is an int64, stored into the int */
                stop_column = Min(tmp, (m + 1) as int64) as c_int;
            }
        }
    }
    /* #endif */

    /*
     * In order to avoid calling pg_mblen_range() repeatedly on each character
     * in s, we cache all the lengths before starting the main loop -- but if
     * all the characters in both strings are single byte, then we skip this
     * and use a fast-path in the main loop.  If only one string contains
     * multi-byte characters, we still build the array, so that the fast-path
     * needn't deal with the case where the array hasn't been initialized.
     */
    if m != slen || n != tlen {
        let mut i: c_int;
        let mut cp: *const c_char = source;

        /* (m + 1) is an int, converted to size_t for the multiplication */
        s_char_len = palloc(((m + 1) as usize).wrapping_mul(size_of::<c_int>())) as *mut c_int;
        i = 0;
        while i < m {
            *s_char_len.offset(i as isize) = pg_mblen_range(cp, send);
            cp = cp.offset(*s_char_len.offset(i as isize) as isize);
            i += 1;
        }
        *s_char_len.offset(i as isize) = 0;
    }

    /* One more cell for initialization column and row. */
    m += 1;
    n += 1;

    /* Previous and current rows of notional array. */
    /* (2 * m) is an int, converted to size_t for the multiplication */
    prev = palloc(((2 * m) as usize).wrapping_mul(size_of::<int64>())) as *mut int64;
    curr = prev.offset(m as isize);

    /*
     * To transform the first i characters of s into the first 0 characters of
     * t, we must perform i deletions.
     */
    {
        let mut i: c_int = START_COLUMN!();

        while i < STOP_COLUMN!() {
            *prev.offset(i as isize) = (i as int64).wrapping_mul(del_c_64);
            i += 1;
        }
    }

    /* Loop through rows of the notional array */
    y = target;
    j = 1;
    while j < n {
        let temp: *mut int64;
        let mut x: *const c_char = source;
        let y_char_len: c_int = if n != tlen + 1 {
            pg_mblen_range(y, tend)
        } else {
            1
        };
        let mut i: c_int;

        /* #ifdef LEVENSHTEIN_LESS_EQUAL */
        if LEVENSHTEIN_LESS_EQUAL {
            /*
             * In the best case, values percolate down the diagonal unchanged, so
             * we must increment stop_column unless it's already on the right end
             * of the array.  The inner loop will read prev[stop_column], so we
             * have to initialize it even though it shouldn't affect the result.
             */
            if stop_column < m {
                *prev.offset(stop_column as isize) = (max_d as int64) + 1;
                stop_column += 1;
            }

            /*
             * The main loop fills in curr, but curr[0] needs a special case: to
             * transform the first 0 characters of s into the first j characters
             * of t, we must perform j insertions.  However, if start_column > 0,
             * this special case does not apply.
             */
            if start_column == 0 {
                *curr.offset(0) = (j as int64).wrapping_mul(ins_c_64);
                i = 1;
            } else {
                i = start_column;
            }
        } else {
            /* #else */
            *curr.offset(0) = (j as int64).wrapping_mul(ins_c_64);
            i = 1;
        }
        /* #endif */

        /*
         * This inner loop is critical to performance, so we include a
         * fast-path to handle the (fairly common) case where no multibyte
         * characters are in the mix.  The fast-path is entitled to assume
         * that if s_char_len is not initialized then BOTH strings contain
         * only single-byte characters.
         */
        if !s_char_len.is_null() {
            /* for (; i < STOP_COLUMN; i++) */
            while i < STOP_COLUMN!() {
                let ins: int64;
                let del: int64;
                let sub: int64;
                let x_char_len: c_int = *s_char_len.offset((i - 1) as isize);

                /*
                 * Calculate costs for insertion, deletion, and substitution.
                 *
                 * When calculating cost for substitution, we compare the last
                 * character of each possibly-multibyte character first,
                 * because that's enough to rule out most mis-matches.  If we
                 * get past that test, then we compare the lengths and the
                 * remaining bytes.
                 */
                ins = (*prev.offset(i as isize)).wrapping_add(ins_c_64);
                del = (*curr.offset((i - 1) as isize)).wrapping_add(del_c_64);
                if *x.offset((x_char_len - 1) as isize) == *y.offset((y_char_len - 1) as isize)
                    && x_char_len == y_char_len
                    && (x_char_len == 1 || rest_of_char_same(x, y, x_char_len))
                {
                    sub = *prev.offset((i - 1) as isize);
                } else {
                    sub = (*prev.offset((i - 1) as isize)).wrapping_add(sub_c_64);
                }

                /* Take the one with minimum cost. */
                *curr.offset(i as isize) = Min(ins, del);
                *curr.offset(i as isize) = Min(*curr.offset(i as isize), sub);

                /* Point to next character. */
                x = x.offset(x_char_len as isize);
                i += 1;
            }
        } else {
            /* for (; i < STOP_COLUMN; i++) */
            while i < STOP_COLUMN!() {
                let ins: int64;
                let del: int64;
                let sub: int64;

                /* Calculate costs for insertion, deletion, and substitution. */
                ins = (*prev.offset(i as isize)).wrapping_add(ins_c_64);
                del = (*curr.offset((i - 1) as isize)).wrapping_add(del_c_64);
                sub = (*prev.offset((i - 1) as isize)).wrapping_add(if *x == *y {
                    0
                } else {
                    sub_c_64
                });

                /* Take the one with minimum cost. */
                *curr.offset(i as isize) = Min(ins, del);
                *curr.offset(i as isize) = Min(*curr.offset(i as isize), sub);

                /* Point to next character. */
                x = x.add(1);
                i += 1;
            }
        }

        /* Swap current row with previous row. */
        temp = curr;
        curr = prev;
        prev = temp;

        /* Point to next character. */
        y = y.offset(y_char_len as isize);

        /* #ifdef LEVENSHTEIN_LESS_EQUAL */
        if LEVENSHTEIN_LESS_EQUAL {
            /*
             * This chunk of code represents a significant performance hit if used
             * in the case where there is no max_d bound.  This is probably not
             * because the max_d >= 0 test itself is expensive, but rather because
             * the possibility of needing to execute this code prevents tight
             * optimization of the loop as a whole.
             */
            if max_d >= 0 {
                /*
                 * The "zero point" is the column of the current row where the
                 * remaining portions of the strings are of equal length.  There
                 * are (n - 1) characters in the target string, of which j have
                 * been transformed.  There are (m - 1) characters in the source
                 * string, so we want to find the value for zp where (n - 1) - j =
                 * (m - 1) - zp.
                 */
                let zp: c_int = j - (n - m);

                /* Check whether the stop column can slide left. */
                while stop_column > 0 {
                    let ii: c_int = stop_column - 1;
                    let net_inserts: c_int = ii - zp;

                    if (*prev.offset(ii as isize)).wrapping_add(if net_inserts > 0 {
                        (net_inserts as int64).wrapping_mul(ins_c_64)
                    } else {
                        ((-net_inserts) as int64).wrapping_mul(del_c_64)
                    }) <= max_d as int64
                    {
                        break;
                    }
                    stop_column -= 1;
                }

                /* Check whether the start column can slide right. */
                while start_column < stop_column {
                    let net_inserts: c_int = start_column - zp;

                    if (*prev.offset(start_column as isize)).wrapping_add(if net_inserts > 0 {
                        (net_inserts as int64).wrapping_mul(ins_c_64)
                    } else {
                        ((-net_inserts) as int64).wrapping_mul(del_c_64)
                    }) <= max_d as int64
                    {
                        break;
                    }

                    /*
                     * We'll never again update these values, so we must make sure
                     * there's nothing here that could confuse any future
                     * iteration of the outer loop.
                     */
                    *prev.offset(start_column as isize) = (max_d as int64) + 1;
                    *curr.offset(start_column as isize) = (max_d as int64) + 1;
                    if start_column != 0 {
                        source = source.offset(if !s_char_len.is_null() {
                            *s_char_len.offset((start_column - 1) as isize)
                        } else {
                            1
                        } as isize);
                    }
                    start_column += 1;
                }

                /* If they cross, we're going to exceed the bound. */
                if start_column >= stop_column {
                    return levenshtein_result((max_d as int64) + 1);
                }
            }
        }
        /* #endif */

        j += 1;
    }

    /*
     * Because the final value was swapped from the previous row to the
     * current row, that's where we'll find it.
     */
    levenshtein_result(*prev.offset((m - 1) as isize))
}
