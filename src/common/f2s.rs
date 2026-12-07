/*---------------------------------------------------------------------------
 *
 * Ryu floating-point output for single precision.
 *
 * Portions Copyright (c) 2018-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/common/f2s.rs
 *
 * Ported from f2s.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 * This is a modification of code taken from github.com/ulfjack/ryu under the
 * terms of the Boost license (not the Apache license). The original copyright
 * notice follows:
 *
 * Copyright 2018 Ulf Adams
 *
 * The contents of this file may be used under the terms of the Apache
 * License, Version 2.0.
 *
 *     (See accompanying file LICENSE-Apache or copy at
 *      http://www.apache.org/licenses/LICENSE-2.0)
 *
 * Alternatively, the contents of this file may be used under the terms of the
 * Boost Software License, Version 1.0.
 *
 *     (See accompanying file LICENSE-Boost or copy at
 *      https://www.boost.org/LICENSE_1_0.txt)
 *
 * Unless required by applicable law or agreed to in writing, this software is
 * distributed on an "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.
 *
 * Port notes.
 *
 * The table of digit_table.h is included from its translation into Rust,
 * which be_common's build script writes into OUT_DIR (src/common/build.rs,
 * ryu_tables_to_rust.rs): the header stays the one source.  The two
 * tables of this file itself are part of its code, and are copied here
 * like the rest of it.  The inline functions of ryu_common.h are twins in
 * ryu_common.rs.
 *
 * Meson compiles f2s.c in a sub-library of its own (`ryu`) whose only flag
 * is a warning option (cflags_no_decl_after_statement); nothing of it
 * reaches the code.  The algorithm is integer arithmetic only: the float is
 * read as its bits, and nothing is computed in floating point.
 *
 * C's unsigned arithmetic wraps; so does every operation here on the
 * algorithm's values, as do the int32 ones (-fwrapv).  Plain operators are
 * left on the loop counters (count, removed), on the output index and the
 * digit positions (at most FLOAT_SHORTEST_DECIMAL_LEN), and on the digit
 * groups of the printing code (each below 10^9, divided by constants).
 *
 *---------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_char, c_int, c_uint, c_void};

use pg_sys::libc::{memcpy, memmove, memset};
use pg_sys::*;

use crate::ryu_common::*;

pg_check_decl!(float_to_shortest_decimal_bufn(_, _));
pg_check_decl!(float_to_shortest_decimal_buf(_, _));
pg_check_decl!(float_to_shortest_decimal(_));

/* #include "digit_table.h" */
include!(concat!(env!("OUT_DIR"), "/digit_table.rs"));
/* #include "ryu_common.h": crate::ryu_common */

const FLOAT_MANTISSA_BITS: c_int = 23;
const FLOAT_EXPONENT_BITS: c_int = 8;
const FLOAT_BIAS: c_int = 127;

/*
 * This table is generated (by the upstream) by PrintFloatLookupTable,
 * and modified (by us) to add UINT64CONST.
 */
const FLOAT_POW5_INV_BITCOUNT: c_int = 59;
static FLOAT_POW5_INV_SPLIT: [uint64; 31] = [
    576460752303423489,
    461168601842738791,
    368934881474191033,
    295147905179352826,
    472236648286964522,
    377789318629571618,
    302231454903657294,
    483570327845851670,
    386856262276681336,
    309485009821345069,
    495176015714152110,
    396140812571321688,
    316912650057057351,
    507060240091291761,
    405648192073033409,
    324518553658426727,
    519229685853482763,
    415383748682786211,
    332306998946228969,
    531691198313966350,
    425352958651173080,
    340282366920938464,
    544451787073501542,
    435561429658801234,
    348449143727040987,
    557518629963265579,
    446014903970612463,
    356811923176489971,
    570899077082383953,
    456719261665907162,
    365375409332725730,
];
const FLOAT_POW5_BITCOUNT: c_int = 61;
static FLOAT_POW5_SPLIT: [uint64; 47] = [
    1152921504606846976,
    1441151880758558720,
    1801439850948198400,
    2251799813685248000,
    1407374883553280000,
    1759218604441600000,
    2199023255552000000,
    1374389534720000000,
    1717986918400000000,
    2147483648000000000,
    1342177280000000000,
    1677721600000000000,
    2097152000000000000,
    1310720000000000000,
    1638400000000000000,
    2048000000000000000,
    1280000000000000000,
    1600000000000000000,
    2000000000000000000,
    1250000000000000000,
    1562500000000000000,
    1953125000000000000,
    1220703125000000000,
    1525878906250000000,
    1907348632812500000,
    1192092895507812500,
    1490116119384765625,
    1862645149230957031,
    1164153218269348144,
    1455191522836685180,
    1818989403545856475,
    2273736754432320594,
    1421085471520200371,
    1776356839400250464,
    2220446049250313080,
    1387778780781445675,
    1734723475976807094,
    2168404344971008868,
    1355252715606880542,
    1694065894508600678,
    2117582368135750847,
    1323488980084844279,
    1654361225106055349,
    2067951531382569187,
    1292469707114105741,
    1615587133892632177,
    2019483917365790221,
];

#[inline(always)]
unsafe fn pow5Factor(mut value: uint32) -> uint32 {
    let mut count: uint32 = 0;

    loop {
        Assert!(value != 0);
        let q: uint32 = value / 5;
        let r: uint32 = value % 5;

        if r != 0 {
            break;
        }

        value = q;
        count += 1;
    }
    count
}

/*  Returns true if value is divisible by 5^p. */
#[inline(always)]
unsafe fn multipleOfPowerOf5(value: uint32, p: uint32) -> bool {
    pow5Factor(value) >= p
}

/*  Returns true if value is divisible by 2^p. */
/* the one caller passes 1 <= p <= 29 (q - 1 with 1 < q < 31) */
#[inline(always)]
fn multipleOfPowerOf2(value: uint32, p: uint32) -> bool {
    /* return __builtin_ctz(value) >= p; */
    (value & ((1 as c_uint) << p).wrapping_sub(1)) == 0
}

/*
 * It seems to be slightly faster to avoid uint128_t here, although the
 * generated code for uint128_t looks slightly nicer.
 */
/*
 * The products of a uint32 and a 32-bit half cannot overflow 64 bits; they
 * and the sums are written with the wrapping operations of C's unsigned
 * arithmetic all the same.  The shifts are by shift - 32 (shift > 32, as
 * asserted) and 32 - s.
 */
#[inline(always)]
unsafe fn mulShift(m: uint32, factor: uint64, shift: int32) -> uint32 {
    /*
     * The casts here help MSVC to avoid calls to the __allmul library
     * function.
     */
    let factorLo: uint32 = factor as uint32;
    let factorHi: uint32 = (factor >> 32) as uint32;
    let bits0: uint64 = (m as uint64).wrapping_mul(factorLo as uint64);
    let bits1: uint64 = (m as uint64).wrapping_mul(factorHi as uint64);

    Assert!(shift > 32);

    if RYU_32_BIT_PLATFORM {
        /* #ifdef RYU_32_BIT_PLATFORM */

        /*
         * On 32-bit platforms we can avoid a 64-bit shift-right since we only
         * need the upper 32 bits of the result and the shift value is > 32.
         */
        let bits0Hi: uint32 = (bits0 >> 32) as uint32;
        let mut bits1Lo: uint32 = bits1 as uint32;
        let mut bits1Hi: uint32 = (bits1 >> 32) as uint32;

        bits1Lo = bits1Lo.wrapping_add(bits0Hi);
        bits1Hi = bits1Hi.wrapping_add((bits1Lo < bits0Hi) as uint32);

        let s: int32 = shift.wrapping_sub(32);

        (bits1Hi << (32 - s)) | (bits1Lo >> s)
    } else {
        /* #else  RYU_32_BIT_PLATFORM */

        let sum: uint64 = (bits0 >> 32).wrapping_add(bits1);
        let shiftedSum: uint64 = sum >> (shift - 32);

        Assert!(shiftedSum <= PG_UINT32_MAX as uint64);
        shiftedSum as uint32

        /* #endif  RYU_32_BIT_PLATFORM */
    }
}

/* q and i are the callers' table indexes (bounded by construction, as in C) */
#[inline(always)]
unsafe fn mulPow5InvDivPow2(m: uint32, q: uint32, j: int32) -> uint32 {
    mulShift(m, *FLOAT_POW5_INV_SPLIT.as_ptr().add(q as usize), j)
}

#[inline(always)]
unsafe fn mulPow5divPow2(m: uint32, i: uint32, j: int32) -> uint32 {
    mulShift(m, *FLOAT_POW5_SPLIT.as_ptr().add(i as usize), j)
}

#[inline(always)]
unsafe fn decimalLength(v: uint32) -> uint32 {
    /* Function precondition: v is not a 10-digit number. */
    /* (9 digits are sufficient for round-tripping.) */
    Assert!(v < 1000000000);
    if v >= 100000000 {
        return 9;
    }
    if v >= 10000000 {
        return 8;
    }
    if v >= 1000000 {
        return 7;
    }
    if v >= 100000 {
        return 6;
    }
    if v >= 10000 {
        return 5;
    }
    if v >= 1000 {
        return 4;
    }
    if v >= 100 {
        return 3;
    }
    if v >= 10 {
        return 2;
    }
    1
}

/*  A floating decimal representing m * 10^e. */
#[derive(Clone, Copy)]
struct floating_decimal_32 {
    mantissa: uint32,
    exponent: int32,
}

/*
 * The C's mixed int32/uint32 expressions are computed in uint32 and
 * converted to int32 on assignment or at the call, as the usual arithmetic
 * conversions do: `ieeeExponent - FLOAT_BIAS - ...`, `-e2 + q + k`,
 * `-e2 + q - 1 + l`, `-e2 - q`, `pow5bits(i) - FLOAT_POW5_BITCOUNT`
 * (negative for small i), `q - k`, `q - 1 - (...)`, `q + e2` and
 * `e10 + removed`.
 */
/*
 * The second loop of the general case divides vp as the first does, and
 * nothing reads it after; the C's dead store is kept (unused_assignments).
 */
#[inline(always)]
#[allow(unused_assignments)]
#[allow(clippy::manual_is_multiple_of)] /* the C's "% 5 == 0", "% 10 == 0", "% 2 == 0" */
unsafe fn f2d(ieeeMantissa: uint32, ieeeExponent: uint32) -> floating_decimal_32 {
    let e2: int32;
    let m2: uint32;

    if ieeeExponent == 0 {
        /* We subtract 2 so that the bounds computation has 2 additional bits. */
        e2 = 1 - FLOAT_BIAS - FLOAT_MANTISSA_BITS - 2;
        m2 = ieeeMantissa;
    } else {
        e2 = ieeeExponent
            .wrapping_sub(FLOAT_BIAS as uint32)
            .wrapping_sub(FLOAT_MANTISSA_BITS as uint32)
            .wrapping_sub(2) as int32;
        m2 = ((1 as c_uint) << FLOAT_MANTISSA_BITS) | ieeeMantissa;
    }

    /*
     * #if STRICTLY_SHORTEST
     *     const bool  even = (m2 & 1) == 0;
     *     const bool  acceptBounds = even;
     * #else
     *     const bool  acceptBounds = false;
     * #endif
     */
    let acceptBounds: bool = if STRICTLY_SHORTEST {
        let even: bool = (m2 & 1) == 0;
        even
    } else {
        false
    };

    /* Step 2: Determine the interval of legal decimal representations. */
    let mv: uint32 = (4 as uint32).wrapping_mul(m2);
    let mp: uint32 = (4 as uint32).wrapping_mul(m2).wrapping_add(2);

    /* Implicit bool -> int conversion. True is 1, false is 0. */
    let mmShift: uint32 = (ieeeMantissa != 0 || ieeeExponent <= 1) as uint32;
    let mm: uint32 = (4 as uint32)
        .wrapping_mul(m2)
        .wrapping_sub(1)
        .wrapping_sub(mmShift);

    /* Step 3: Convert to a decimal power base using 64-bit arithmetic. */
    let mut vr: uint32;
    let mut vp: uint32;
    let mut vm: uint32;
    let e10: int32;
    let mut vmIsTrailingZeros: bool = false;
    let mut vrIsTrailingZeros: bool = false;
    let mut lastRemovedDigit: uint8 = 0;

    if e2 >= 0 {
        let q: uint32 = log10Pow2(e2) as uint32;

        e10 = q as int32;

        let k: int32 = (FLOAT_POW5_INV_BITCOUNT as uint32)
            .wrapping_add(pow5bits(q as int32))
            .wrapping_sub(1) as int32;
        let i: int32 = (e2.wrapping_neg() as uint32)
            .wrapping_add(q)
            .wrapping_add(k as uint32) as int32;

        vr = mulPow5InvDivPow2(mv, q, i);
        vp = mulPow5InvDivPow2(mp, q, i);
        vm = mulPow5InvDivPow2(mm, q, i);

        if q != 0 && vp.wrapping_sub(1) / 10 <= vm / 10 {
            /*
             * We need to know one removed digit even if we are not going to
             * loop below. We could use q = X - 1 above, except that would
             * require 33 bits for the result, and we've found that 32-bit
             * arithmetic is faster even on 64-bit machines.
             */
            let l: int32 = (FLOAT_POW5_INV_BITCOUNT as uint32)
                .wrapping_add(pow5bits(q.wrapping_sub(1) as int32))
                .wrapping_sub(1) as int32;

            lastRemovedDigit = (mulPow5InvDivPow2(
                mv,
                q.wrapping_sub(1),
                (e2.wrapping_neg() as uint32)
                    .wrapping_add(q)
                    .wrapping_sub(1)
                    .wrapping_add(l as uint32) as int32,
            ) % 10) as uint8;
        }
        if q <= 9 {
            /*
             * The largest power of 5 that fits in 24 bits is 5^10, but q <= 9
             * seems to be safe as well.
             *
             * Only one of mp, mv, and mm can be a multiple of 5, if any.
             */
            if mv % 5 == 0 {
                vrIsTrailingZeros = multipleOfPowerOf5(mv, q);
            } else if acceptBounds {
                vmIsTrailingZeros = multipleOfPowerOf5(mm, q);
            } else {
                vp = vp.wrapping_sub(multipleOfPowerOf5(mp, q) as uint32);
            }
        }
    } else {
        let q: uint32 = log10Pow5(e2.wrapping_neg()) as uint32;

        e10 = q.wrapping_add(e2 as uint32) as int32;

        let i: int32 = (e2.wrapping_neg() as uint32).wrapping_sub(q) as int32;
        let k: int32 = pow5bits(i).wrapping_sub(FLOAT_POW5_BITCOUNT as uint32) as int32;
        let mut j: int32 = q.wrapping_sub(k as uint32) as int32;

        vr = mulPow5divPow2(mv, i as uint32, j);
        vp = mulPow5divPow2(mp, i as uint32, j);
        vm = mulPow5divPow2(mm, i as uint32, j);

        if q != 0 && vp.wrapping_sub(1) / 10 <= vm / 10 {
            j = q.wrapping_sub(1).wrapping_sub(
                pow5bits(i.wrapping_add(1)).wrapping_sub(FLOAT_POW5_BITCOUNT as uint32),
            ) as int32;
            lastRemovedDigit = (mulPow5divPow2(mv, i.wrapping_add(1) as uint32, j) % 10) as uint8;
        }
        if q <= 1 {
            /*
             * {vr,vp,vm} is trailing zeros if {mv,mp,mm} has at least q
             * trailing 0 bits.
             */
            /* mv = 4 * m2, so it always has at least two trailing 0 bits. */
            vrIsTrailingZeros = true;
            if acceptBounds {
                /*
                 * mm = mv - 1 - mmShift, so it has 1 trailing 0 bit iff
                 * mmShift == 1.
                 */
                vmIsTrailingZeros = mmShift == 1;
            } else {
                /*
                 * mp = mv + 2, so it always has at least one trailing 0 bit.
                 */
                vp = vp.wrapping_sub(1);
            }
        } else if q < 31 {
            /* TODO(ulfjack):Use a tighter bound here. */
            vrIsTrailingZeros = multipleOfPowerOf2(mv, q - 1);
        }
    }

    /*
     * Step 4: Find the shortest decimal representation in the interval of
     * legal representations.
     */
    let mut removed: uint32 = 0;
    let output: uint32;

    if vmIsTrailingZeros || vrIsTrailingZeros {
        /* General case, which happens rarely (~4.0%). */
        while vp / 10 > vm / 10 {
            vmIsTrailingZeros &= vm.wrapping_sub((vm / 10).wrapping_mul(10)) == 0;
            vrIsTrailingZeros &= lastRemovedDigit == 0;
            lastRemovedDigit = (vr % 10) as uint8;
            vr /= 10;
            vp /= 10;
            vm /= 10;
            removed += 1;
        }
        if vmIsTrailingZeros {
            while vm % 10 == 0 {
                vrIsTrailingZeros &= lastRemovedDigit == 0;
                lastRemovedDigit = (vr % 10) as uint8;
                vr /= 10;
                vp /= 10;
                vm /= 10;
                removed += 1;
            }
        }

        if vrIsTrailingZeros && lastRemovedDigit == 5 && vr % 2 == 0 {
            /* Round even if the exact number is .....50..0. */
            lastRemovedDigit = 4;
        }

        /*
         * We need to take vr + 1 if vr is outside bounds or we need to round
         * up.
         */
        output = vr.wrapping_add(
            ((vr == vm && (!acceptBounds || !vmIsTrailingZeros)) || lastRemovedDigit >= 5)
                as uint32,
        );
    } else {
        /*
         * Specialized for the common case (~96.0%). Percentages below are
         * relative to this.
         *
         * Loop iterations below (approximately): 0: 13.6%, 1: 70.7%, 2:
         * 14.1%, 3: 1.39%, 4: 0.14%, 5+: 0.01%
         */
        while vp / 10 > vm / 10 {
            lastRemovedDigit = (vr % 10) as uint8;
            vr /= 10;
            vp /= 10;
            vm /= 10;
            removed += 1;
        }

        /*
         * We need to take vr + 1 if vr is outside bounds or we need to round
         * up.
         */
        output = vr.wrapping_add((vr == vm || lastRemovedDigit >= 5) as uint32);
    }

    let exp: int32 = (e10 as uint32).wrapping_add(removed) as int32;

    /* uninitialized in the C */
    let mut fd: floating_decimal_32 = floating_decimal_32 {
        mantissa: 0,
        exponent: 0,
    };

    fd.exponent = exp;
    fd.mantissa = output;
    fd
}

/*
 * `result + index + olength - i - 2` (and the like) is pointer arithmetic
 * on the int index, the uint32 olength and the uint32 i; the position is
 * inside the caller's buffer, and is computed here in isize.
 */
#[inline(always)]
unsafe fn to_chars_f(v: floating_decimal_32, olength: uint32, result: *mut c_char) -> c_int {
    /* Step 5: Print the decimal representation. */
    let mut index: c_int = 0;

    let mut output: uint32 = v.mantissa;
    let exp: int32 = v.exponent;

    /*----
     * On entry, mantissa * 10^exp is the result to be output.
     * Caller has already done the - sign if needed.
     *
     * We want to insert the point somewhere depending on the output length
     * and exponent, which might mean adding zeros:
     *
     *            exp  | format
     *            1+   |  ddddddddd000000
     *            0    |  ddddddddd
     *  -1 .. -len+1   |  dddddddd.d to d.ddddddddd
     *  -len ...       |  0.ddddddddd to 0.000dddddd
     */
    let mut i: uint32 = 0;
    /* int32 + uint32 is computed in uint32 */
    let nexp: int32 = (exp as uint32).wrapping_add(olength) as int32;

    if nexp <= 0 {
        /* -nexp is number of 0s to add after '.' */
        Assert!(nexp >= -3);
        /* 0.000ddddd */
        index = 2 - nexp;
        /* copy 8 bytes rather than 5 to let compiler optimize */
        memcpy(
            result as *mut c_void,
            c"0.000000".as_ptr() as *const c_void,
            8,
        );
    } else if exp < 0 {
        /*
         * dddd.dddd; leave space at the start and move the '.' in after
         */
        index = 1;
    } else {
        /*
         * We can save some code later by pre-filling with zeros. We know that
         * there can be no more than 6 output digits in this form, otherwise
         * we would not choose fixed-point output. memset 8 rather than 6
         * bytes to let the compiler optimize it.
         */
        Assert!(exp < 6 && (exp as uint32).wrapping_add(olength) <= 6);
        memset(result as *mut c_void, b'0' as c_int, 8);
    }

    while output >= 10000 {
        let c: uint32 = output - 10000 * (output / 10000);
        let c0: uint32 = (c % 100) << 1;
        let c1: uint32 = (c / 100) << 1;

        output /= 10000;

        memcpy(
            result.offset(index as isize + olength as isize - i as isize - 2) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(c0 as usize) as *const c_void,
            2,
        );
        memcpy(
            result.offset(index as isize + olength as isize - i as isize - 4) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(c1 as usize) as *const c_void,
            2,
        );
        i += 4;
    }
    if output >= 100 {
        let c: uint32 = (output % 100) << 1;

        output /= 100;
        memcpy(
            result.offset(index as isize + olength as isize - i as isize - 2) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(c as usize) as *const c_void,
            2,
        );
        i += 2;
    }
    if output >= 10 {
        let c: uint32 = output << 1;

        memcpy(
            result.offset(index as isize + olength as isize - i as isize - 2) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(c as usize) as *const c_void,
            2,
        );
    } else {
        *result.offset(index as isize) = (b'0' as uint32 + output) as c_char;
    }

    if index == 1 {
        /*
         * nexp is 1..6 here, representing the number of digits before the
         * point. A value of 7+ is not possible because we switch to
         * scientific notation when the display exponent reaches 6.
         */
        Assert!(nexp < 7);
        /* gcc only seems to want to optimize memmove for small 2^n */
        if nexp & 4 != 0 {
            memmove(
                result.offset(index as isize - 1) as *mut c_void,
                result.offset(index as isize) as *const c_void,
                4,
            );
            index += 4;
        }
        if nexp & 2 != 0 {
            memmove(
                result.offset(index as isize - 1) as *mut c_void,
                result.offset(index as isize) as *const c_void,
                2,
            );
            index += 2;
        }
        if nexp & 1 != 0 {
            *result.offset(index as isize - 1) = *result.offset(index as isize);
        }
        *result.offset(nexp as isize) = b'.' as c_char;
        /* uint32 + int, converted to int */
        index = olength.wrapping_add(1) as c_int;
    } else if exp >= 0 {
        /* we supplied the trailing zeros earlier, now just set the length. */
        index = olength.wrapping_add(exp as uint32) as c_int;
    } else {
        index = olength.wrapping_add((2 - nexp) as uint32) as c_int;
    }

    index
}

#[inline(always)]
unsafe fn to_chars(v: floating_decimal_32, sign: bool, result: *mut c_char) -> c_int {
    /* Step 5: Print the decimal representation. */
    let mut index: c_int = 0;

    let mut output: uint32 = v.mantissa;
    let mut olength: uint32 = decimalLength(output);
    /* int32 + uint32 - int is computed in uint32 */
    let mut exp: int32 = (v.exponent as uint32).wrapping_add(olength).wrapping_sub(1) as int32;

    if sign {
        *result.offset(index as isize) = b'-' as c_char;
        index += 1;
    }

    /*
     * The thresholds for fixed-point output are chosen to match printf
     * defaults. Beware that both the code of to_chars_f and the value of
     * FLOAT_SHORTEST_DECIMAL_LEN are sensitive to these thresholds.
     */
    if exp >= -4 && exp < 6 {
        return to_chars_f(v, olength, result.offset(index as isize)) + sign as c_int;
    }

    /*
     * If v.exponent is exactly 0, we might have reached here via the small
     * integer fast path, in which case v.mantissa might contain trailing
     * (decimal) zeros. For scientific notation we need to move these zeros
     * into the exponent. (For fixed point this doesn't matter, which is why
     * we do this here rather than above.)
     *
     * Since we already calculated the display exponent (exp) above based on
     * the old decimal length, that value does not change here. Instead, we
     * just reduce the display length for each digit removed.
     *
     * If we didn't get here via the fast path, the raw exponent will not
     * usually be 0, and there will be no trailing zeros, so we pay no more
     * than one div10/multiply extra cost. We claw back half of that by
     * checking for divisibility by 2 before dividing by 10.
     */
    if v.exponent == 0 {
        while (output & 1) == 0 {
            let q: uint32 = output / 10;
            let r: uint32 = output.wrapping_sub((10 as uint32).wrapping_mul(q));

            if r != 0 {
                break;
            }
            output = q;
            olength -= 1;
        }
    }

    /*----
     * Print the decimal digits.
     * The following code is equivalent to:
     *
     * for (uint32 i = 0; i < olength - 1; ++i) {
     *   const uint32 c = output % 10; output /= 10;
     *   result[index + olength - i] = (char) ('0' + c);
     * }
     * result[index] = '0' + output % 10;
     */
    let mut i: uint32 = 0;

    while output >= 10000 {
        let c: uint32 = output - 10000 * (output / 10000);
        let c0: uint32 = (c % 100) << 1;
        let c1: uint32 = (c / 100) << 1;

        output /= 10000;

        memcpy(
            result.offset(index as isize + olength as isize - i as isize - 1) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(c0 as usize) as *const c_void,
            2,
        );
        memcpy(
            result.offset(index as isize + olength as isize - i as isize - 3) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(c1 as usize) as *const c_void,
            2,
        );
        i += 4;
    }
    if output >= 100 {
        let c: uint32 = (output % 100) << 1;

        output /= 100;
        memcpy(
            result.offset(index as isize + olength as isize - i as isize - 1) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(c as usize) as *const c_void,
            2,
        );
        i += 2;
    }
    if output >= 10 {
        let c: uint32 = output << 1;

        /*
         * We can't use memcpy here: the decimal dot goes between these two
         * digits.
         */
        *result.offset(index as isize + olength as isize - i as isize) =
            *DIGIT_TABLE.as_ptr().add(c as usize + 1);
        *result.offset(index as isize) = *DIGIT_TABLE.as_ptr().add(c as usize);
    } else {
        *result.offset(index as isize) = (b'0' as uint32 + output) as c_char;
    }

    /* Print decimal point if needed. */
    if olength > 1 {
        *result.offset(index as isize + 1) = b'.' as c_char;
        /* index += olength + 1: computed in uint32, converted back to int */
        index = (index as uint32).wrapping_add(olength.wrapping_add(1)) as c_int;
    } else {
        index += 1;
    }

    /* Print the exponent. */
    *result.offset(index as isize) = b'e' as c_char;
    index += 1;
    if exp < 0 {
        *result.offset(index as isize) = b'-' as c_char;
        index += 1;
        exp = exp.wrapping_neg();
    } else {
        *result.offset(index as isize) = b'+' as c_char;
        index += 1;
    }

    memcpy(
        result.offset(index as isize) as *mut c_void,
        DIGIT_TABLE.as_ptr().offset(2 * exp as isize) as *const c_void,
        2,
    );
    index += 2;

    index
}

#[inline(always)]
unsafe fn f2d_small_int(
    ieeeMantissa: uint32,
    ieeeExponent: uint32,
    v: *mut floating_decimal_32,
) -> bool {
    /* ieeeExponent is at most 255 */
    let e2: int32 = ieeeExponent as int32 - FLOAT_BIAS - FLOAT_MANTISSA_BITS;

    /*
     * Avoid using multiple "return false;" here since it tends to provoke the
     * compiler into inlining multiple copies of f2d, which is undesirable.
     */

    if e2 >= -FLOAT_MANTISSA_BITS && e2 <= 0 {
        /*----
         * Since 2^23 <= m2 < 2^24 and 0 <= -e2 <= 23:
         *   1 <= f = m2 / 2^-e2 < 2^24.
         *
         * Test if the lower -e2 bits of the significand are 0, i.e. whether
         * the fraction is 0. We can use ieeeMantissa here, since the implied
         * 1 bit can never be tested by this; the implied 1 can only be part
         * of a fraction if e2 < -FLOAT_MANTISSA_BITS which we already
         * checked. (e.g. 0.5 gives ieeeMantissa == 0 and e2 == -24)
         */
        let mask: uint32 = ((1 as c_uint) << -e2).wrapping_sub(1);
        let fraction: uint32 = ieeeMantissa & mask;

        if fraction == 0 {
            /*----
             * f is an integer in the range [1, 2^24).
             * Note: mantissa might contain trailing (decimal) 0's.
             * Note: since 2^24 < 10^9, there is no need to adjust
             * decimalLength().
             */
            let m2: uint32 = ((1 as c_uint) << FLOAT_MANTISSA_BITS) | ieeeMantissa;

            (*v).mantissa = m2 >> -e2;
            (*v).exponent = 0;
            return true;
        }
    }

    false
}

/*
 * Store the shortest decimal representation of the given float as an
 * UNTERMINATED string in the caller's supplied buffer (which must be at least
 * FLOAT_SHORTEST_DECIMAL_LEN-1 bytes long).
 *
 * Returns the number of bytes stored.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float_to_shortest_decimal_bufn(f: f32, result: *mut c_char) -> c_int {
    /*
     * Step 1: Decode the floating-point number, and unify normalized and
     * subnormal cases.
     */
    let bits: uint32 = float_to_bits(f);

    /* Decode bits into sign, mantissa, and exponent. */
    let ieeeSign: bool = ((bits >> (FLOAT_MANTISSA_BITS + FLOAT_EXPONENT_BITS)) & 1) != 0;
    let ieeeMantissa: uint32 = bits & (((1 as c_uint) << FLOAT_MANTISSA_BITS) - 1);
    let ieeeExponent: uint32 =
        (bits >> FLOAT_MANTISSA_BITS) & (((1 as c_uint) << FLOAT_EXPONENT_BITS) - 1);

    /* Case distinction; exit early for the easy cases. */
    if ieeeExponent == (((1 as c_uint) << FLOAT_EXPONENT_BITS) - 1)
        || (ieeeExponent == 0 && ieeeMantissa == 0)
    {
        return copy_special_str(result, ieeeSign, ieeeExponent != 0, ieeeMantissa != 0);
    }

    /* uninitialized in the C */
    let mut v: floating_decimal_32 = floating_decimal_32 {
        mantissa: 0,
        exponent: 0,
    };
    let isSmallInt: bool = f2d_small_int(ieeeMantissa, ieeeExponent, &raw mut v);

    if !isSmallInt {
        v = f2d(ieeeMantissa, ieeeExponent);
    }

    to_chars(v, ieeeSign, result)
}

/*
 * Store the shortest decimal representation of the given float as a
 * null-terminated string in the caller's supplied buffer (which must be at
 * least FLOAT_SHORTEST_DECIMAL_LEN bytes long).
 *
 * Returns the string length.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float_to_shortest_decimal_buf(f: f32, result: *mut c_char) -> c_int {
    let index: c_int = float_to_shortest_decimal_bufn(f, result);

    /* Terminate the string. */
    Assert!(index < FLOAT_SHORTEST_DECIMAL_LEN as c_int);
    *result.offset(index as isize) = b'\0' as c_char;
    index
}

/*
 * Return the shortest decimal representation as a null-terminated palloc'd
 * string (outside the backend, uses malloc() instead).
 *
 * Caller is responsible for freeing the result.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn float_to_shortest_decimal(f: f32) -> *mut c_char {
    let result: *mut c_char = palloc(FLOAT_SHORTEST_DECIMAL_LEN as Size) as *mut c_char;

    float_to_shortest_decimal_buf(f, result);
    result
}
