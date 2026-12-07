/*---------------------------------------------------------------------------
 *
 * Ryu floating-point output for double precision.
 *
 * Portions Copyright (c) 2018-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/common/d2s.rs
 *
 * Ported from d2s.c.  The C file stays in the tree for the frontend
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
 * The tables of d2s_full_table.h and digit_table.h are included from their
 * translations into Rust, which be_common's build script writes into OUT_DIR
 * (src/common/build.rs, ryu_tables_to_rust.rs): the headers stay the one
 * source.  The inline functions of ryu_common.h and d2s_intrinsics.h are
 * twins in ryu_common.rs and d2s_intrinsics.rs.
 *
 * Meson compiles d2s.c in a sub-library of its own (`ryu`) whose only flag
 * is a warning option (cflags_no_decl_after_statement); nothing of it
 * reaches the code.  The algorithm is integer arithmetic only: the double is
 * read as its bits, and nothing is computed in floating point.
 *
 * C's unsigned arithmetic wraps; so does every operation here on the
 * algorithm's values, as do the int32 ones (-fwrapv).  Plain operators are
 * left on the loop counters (count, removed), on the output index and the
 * digit positions (at most DOUBLE_SHORTEST_DECIMAL_LEN), and on the digit
 * groups of the printing code (each below 10^8, divided by constants).
 *
 *---------------------------------------------------------------------------
 */

/*
 *  Runtime compiler options:
 *
 *  -DRYU_ONLY_64_BIT_OPS Avoid using uint128 or 64-bit intrinsics. Slower,
 *      depending on your compiler.
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_char, c_int, c_uint, c_void};

use pg_sys::libc::{memcpy, memmove, memset};
use pg_sys::*;

use crate::d2s_intrinsics::*;
use crate::ryu_common::*;

pg_check_decl!(double_to_shortest_decimal_bufn(_, _));
pg_check_decl!(double_to_shortest_decimal_buf(_, _));
pg_check_decl!(double_to_shortest_decimal(_));

/*
 * For consistency, we use 128-bit types if and only if the rest of PG also
 * does, even though we could use them here without worrying about the
 * alignment concerns that apply elsewhere.
 */
/*
 * #if !defined(HAVE_INT128) && defined(_MSC_VER) \
 *     && !defined(RYU_ONLY_64_BIT_OPS) && defined(_M_X64)
 * #define HAS_64_BIT_INTRINSICS
 * #endif
 *
 * Not defined in any build of this tree (MSVC only); see d2s_intrinsics.rs.
 * HAVE_INT128 is defined by c.h exactly when pg_config.h defines
 * PG_INT128_TYPE, which is the cfg the code below tests (as numeric.rs does).
 */

/* #include "ryu_common.h": crate::ryu_common */
/* #include "digit_table.h" */
include!(concat!(env!("OUT_DIR"), "/digit_table.rs"));
/* #include "d2s_full_table.h" */
include!(concat!(env!("OUT_DIR"), "/d2s_full_table.rs"));
/* #include "d2s_intrinsics.h": crate::d2s_intrinsics */

const DOUBLE_MANTISSA_BITS: c_int = 52;
const DOUBLE_EXPONENT_BITS: c_int = 11;
const DOUBLE_BIAS: c_int = 1023;

const DOUBLE_POW5_INV_BITCOUNT: c_int = 122;
const DOUBLE_POW5_BITCOUNT: c_int = 121;

#[inline(always)]
unsafe fn pow5Factor(mut value: uint64) -> uint32 {
    let mut count: uint32 = 0;

    loop {
        Assert!(value != 0);
        let q: uint64 = div5(value);
        let r: uint32 = value.wrapping_sub((5 as uint64).wrapping_mul(q)) as uint32;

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
unsafe fn multipleOfPowerOf5(value: uint64, p: uint32) -> bool {
    /*
     * I tried a case distinction on p, but there was no performance
     * difference.
     */
    pow5Factor(value) >= p
}

/*  Returns true if value is divisible by 2^p. */
/* the one caller passes 1 <= p <= 61 (q - 1 with 1 < q < 63) */
#[inline(always)]
fn multipleOfPowerOf2(value: uint64, p: uint32) -> bool {
    /* return __builtin_ctzll(value) >= p; */
    (value & (((1 as uint64) << p).wrapping_sub(1))) == 0
}

/*
 * We need a 64x128-bit multiplication and a subsequent 128-bit shift.
 *
 * Multiplication:
 *
 *    The 64-bit factor is variable and passed in, the 128-bit factor comes
 *    from a lookup table. We know that the 64-bit factor only has 55
 *    significant bits (i.e., the 9 topmost bits are zeros). The 128-bit
 *    factor only has 124 significant bits (i.e., the 4 topmost bits are
 *    zeros).
 *
 * Shift:
 *
 *    In principle, the multiplication result requires 55 + 124 = 179 bits to
 *    represent. However, we then shift this value to the right by j, which is
 *    at least j >= 115, so the result is guaranteed to fit into 179 - 115 =
 *    64 bits. This means that we only need the topmost 64 significant bits of
 *    the 64x128-bit multiplication.
 *
 * There are several ways to do this:
 *
 *  1. Best case: the compiler exposes a 128-bit type.
 *     We perform two 64x64-bit multiplications, add the higher 64 bits of the
 *     lower result to the higher result, and shift by j - 64 bits.
 *
 *     We explicitly cast from 64-bit to 128-bit, so the compiler can tell
 *     that these are only 64-bit inputs, and can map these to the best
 *     possible sequence of assembly instructions. x86-64 machines happen to
 *     have matching assembly instructions for 64x64-bit multiplications and
 *     128-bit shifts.
 *
 *  2. Second best case: the compiler exposes intrinsics for the x86-64
 *     assembly instructions mentioned in 1.
 *
 *  3. We only have 64x64 bit instructions that return the lower 64 bits of
 *     the result, i.e., we have to use plain C.
 *
 *     Our inputs are less than the full width, so we have three options:
 *     a. Ignore this fact and just implement the intrinsics manually.
 *     b. Split both into 31-bit pieces, which guarantees no internal
 *        overflow, but requires extra work upfront (unless we change the
 *        lookup table).
 *     c. Split only the first factor into 31-bit pieces, which also
 *        guarantees no internal overflow, but requires extra work since the
 *        intermediate results are not perfectly aligned.
 */
/* #if defined(HAVE_INT128) */

/*  Best case: use 128-bit type. */
/* mul points at a row of DOUBLE_POW5_INV_SPLIT or DOUBLE_POW5_SPLIT */
#[cfg(PG_INT128_TYPE)]
#[inline(always)]
unsafe fn mulShift(m: uint64, mul: *const uint64, j: int32) -> uint64 {
    let b0: uint128 = (m as uint128).wrapping_mul(*mul.add(0) as uint128);
    let b2: uint128 = (m as uint128).wrapping_mul(*mul.add(1) as uint128);

    /* j - 64 is 49 to 58 (d2s_intrinsics.h) */
    (((b0 >> 64).wrapping_add(b2)) >> (j - 64)) as uint64
}

#[cfg(PG_INT128_TYPE)]
#[inline(always)]
unsafe fn mulShiftAll(
    m: uint64,
    mul: *const uint64,
    j: int32,
    vp: *mut uint64,
    vm: *mut uint64,
    mmShift: uint32,
) -> uint64 {
    *vp = mulShift((4 as uint64).wrapping_mul(m).wrapping_add(2), mul, j);
    *vm = mulShift(
        (4 as uint64)
            .wrapping_mul(m)
            .wrapping_sub(1)
            .wrapping_sub(mmShift as uint64),
        mul,
        j,
    );
    mulShift((4 as uint64).wrapping_mul(m), mul, j)
}

/*
 * #elif defined(HAS_64_BIT_INTRINSICS)
 *
 * static inline uint64
 * mulShift(const uint64 m, const uint64 *const mul, const int32 j)
 * {
 *     ... (umul128 and shiftright128 of the intrinsics)
 * }
 *
 * static inline uint64
 * mulShiftAll(const uint64 m, const uint64 *const mul, const int32 j,
 *             uint64 *const vp, uint64 *const vm, const uint32 mmShift)
 * {
 *     *vp = mulShift(4 * m + 2, mul, j);
 *     *vm = mulShift(4 * m - 1 - mmShift, mul, j);
 *     return mulShift(4 * m, mul, j);
 * }
 *
 * Not ported: MSVC only (see above).
 */

/*
 * #else  // !defined(HAVE_INT128) && !defined(HAS_64_BIT_INTRINSICS)
 *
 * Compiled where pg_config.h has no PG_INT128_TYPE; neither build here is
 * such a one.
 */
#[cfg(not(PG_INT128_TYPE))]
#[inline(always)]
unsafe fn mulShiftAll(
    mut m: uint64,
    mul: *const uint64,
    j: int32,
    vp: *mut uint64,
    vm: *mut uint64,
    mmShift: uint32,
) -> uint64 {
    m <<= 1; /* m is maximum 55 bits */

    let mut tmp: uint64 = 0;
    let lo: uint64 = umul128(m, *mul.add(0), &raw mut tmp);
    let mut hi: uint64 = 0;
    let mid: uint64 = tmp.wrapping_add(umul128(m, *mul.add(1), &raw mut hi));

    hi = hi.wrapping_add((mid < tmp) as uint64); /* overflow into hi */

    let lo2: uint64 = lo.wrapping_add(*mul.add(0));
    let mid2: uint64 = mid
        .wrapping_add(*mul.add(1))
        .wrapping_add((lo2 < lo) as uint64);
    let hi2: uint64 = hi.wrapping_add((mid2 < mid) as uint64);

    *vp = shiftright128(mid2, hi2, j.wrapping_sub(64).wrapping_sub(1) as uint32);

    if mmShift == 1 {
        let lo3: uint64 = lo.wrapping_sub(*mul.add(0));
        let mid3: uint64 = mid
            .wrapping_sub(*mul.add(1))
            .wrapping_sub((lo3 > lo) as uint64);
        let hi3: uint64 = hi.wrapping_sub((mid3 > mid) as uint64);

        *vm = shiftright128(mid3, hi3, j.wrapping_sub(64).wrapping_sub(1) as uint32);
    } else {
        let lo3: uint64 = lo.wrapping_add(lo);
        let mid3: uint64 = mid.wrapping_add(mid).wrapping_add((lo3 < lo) as uint64);
        let hi3: uint64 = hi.wrapping_add(hi).wrapping_add((mid3 < mid) as uint64);
        let lo4: uint64 = lo3.wrapping_sub(*mul.add(0));
        let mid4: uint64 = mid3
            .wrapping_sub(*mul.add(1))
            .wrapping_sub((lo4 > lo3) as uint64);
        let hi4: uint64 = hi3.wrapping_sub((mid4 > mid3) as uint64);

        *vm = shiftright128(mid4, hi4, j.wrapping_sub(64) as uint32);
    }

    shiftright128(mid, hi, j.wrapping_sub(64).wrapping_sub(1) as uint32)
}

/* #endif							/* // HAS_64_BIT_INTRINSICS */ */

/* the constants are C longs, compared as unsigned long with the uint64 */
#[inline(always)]
unsafe fn decimalLength(v: uint64) -> uint32 {
    /* This is slightly faster than a loop. */
    /* The average output length is 16.38 digits, so we check high-to-low. */
    /* Function precondition: v is not an 18, 19, or 20-digit number. */
    /* (17 digits are sufficient for round-tripping.) */
    Assert!(v < 100000000000000000);
    if v >= 10000000000000000 {
        return 17;
    }
    if v >= 1000000000000000 {
        return 16;
    }
    if v >= 100000000000000 {
        return 15;
    }
    if v >= 10000000000000 {
        return 14;
    }
    if v >= 1000000000000 {
        return 13;
    }
    if v >= 100000000000 {
        return 12;
    }
    if v >= 10000000000 {
        return 11;
    }
    if v >= 1000000000 {
        return 10;
    }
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
struct floating_decimal_64 {
    mantissa: uint64,
    exponent: int32,
}

/*
 * The C's mixed int32/uint32 expressions are computed in uint32 and
 * converted to int32 on assignment, as the usual arithmetic conversions do:
 * `ieeeExponent - DOUBLE_BIAS - ...`, `-e2 + q + k`, `-e2 - q`,
 * `pow5bits(i) - DOUBLE_POW5_BITCOUNT` (negative for small i), `q - k`,
 * `q + e2` and `e10 + removed`.
 */
#[inline(always)]
#[allow(clippy::manual_is_multiple_of)] /* the C's "vr % 2 == 0" */
unsafe fn d2d(ieeeMantissa: uint64, ieeeExponent: uint32) -> floating_decimal_64 {
    let e2: int32;
    let m2: uint64;

    if ieeeExponent == 0 {
        /* We subtract 2 so that the bounds computation has 2 additional bits. */
        e2 = 1 - DOUBLE_BIAS - DOUBLE_MANTISSA_BITS - 2;
        m2 = ieeeMantissa;
    } else {
        e2 = ieeeExponent
            .wrapping_sub(DOUBLE_BIAS as uint32)
            .wrapping_sub(DOUBLE_MANTISSA_BITS as uint32)
            .wrapping_sub(2) as int32;
        m2 = ((1 as uint64) << DOUBLE_MANTISSA_BITS) | ieeeMantissa;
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
    let mv: uint64 = (4 as uint64).wrapping_mul(m2);

    /* Implicit bool -> int conversion. True is 1, false is 0. */
    let mmShift: uint32 = (ieeeMantissa != 0 || ieeeExponent <= 1) as uint32;

    /* We would compute mp and mm like this: */
    /* uint64 mp = 4 * m2 + 2; */
    /* uint64 mm = mv - 1 - mmShift; */

    /* Step 3: Convert to a decimal power base using 128-bit arithmetic. */
    let mut vr: uint64;
    /* vp and vm are filled in by mulShiftAll */
    let mut vp: uint64 = 0;
    let mut vm: uint64 = 0;
    let e10: int32;
    let mut vmIsTrailingZeros: bool = false;
    let mut vrIsTrailingZeros: bool = false;

    if e2 >= 0 {
        /*
         * I tried special-casing q == 0, but there was no effect on
         * performance.
         *
         * This expr is slightly faster than max(0, log10Pow2(e2) - 1).
         */
        let q: uint32 = log10Pow2(e2).wrapping_sub((e2 > 3) as int32) as uint32;
        let k: int32 = (DOUBLE_POW5_INV_BITCOUNT as uint32)
            .wrapping_add(pow5bits(q as int32))
            .wrapping_sub(1) as int32;
        let i: int32 = (e2.wrapping_neg() as uint32)
            .wrapping_add(q)
            .wrapping_add(k as uint32) as int32;

        e10 = q as int32;

        vr = mulShiftAll(
            m2,
            DOUBLE_POW5_INV_SPLIT
                .as_ptr()
                .add(q as usize)
                .cast::<uint64>(),
            i,
            &raw mut vp,
            &raw mut vm,
            mmShift,
        );

        if q <= 21 {
            /*
             * This should use q <= 22, but I think 21 is also safe. Smaller
             * values may still be safe, but it's more difficult to reason
             * about them.
             *
             * Only one of mp, mv, and mm can be a multiple of 5, if any.
             */
            let mvMod5: uint32 = mv.wrapping_sub((5 as uint64).wrapping_mul(div5(mv))) as uint32;

            if mvMod5 == 0 {
                vrIsTrailingZeros = multipleOfPowerOf5(mv, q);
            } else if acceptBounds {
                /*----
                 * Same as min(e2 + (~mm & 1), pow5Factor(mm)) >= q
                 * <=> e2 + (~mm & 1) >= q && pow5Factor(mm) >= q
                 * <=> true && pow5Factor(mm) >= q, since e2 >= q.
                 *----
                 */
                vmIsTrailingZeros =
                    multipleOfPowerOf5(mv.wrapping_sub(1).wrapping_sub(mmShift as uint64), q);
            } else {
                /* Same as min(e2 + 1, pow5Factor(mp)) >= q. */
                vp = vp.wrapping_sub(multipleOfPowerOf5(mv.wrapping_add(2), q) as uint64);
            }
        }
    } else {
        /*
         * This expression is slightly faster than max(0, log10Pow5(-e2) - 1).
         */
        let q: uint32 =
            log10Pow5(e2.wrapping_neg()).wrapping_sub((e2.wrapping_neg() > 1) as int32) as uint32;
        let i: int32 = (e2.wrapping_neg() as uint32).wrapping_sub(q) as int32;
        let k: int32 = pow5bits(i).wrapping_sub(DOUBLE_POW5_BITCOUNT as uint32) as int32;
        let j: int32 = q.wrapping_sub(k as uint32) as int32;

        e10 = q.wrapping_add(e2 as uint32) as int32;

        vr = mulShiftAll(
            m2,
            DOUBLE_POW5_SPLIT
                .as_ptr()
                .offset(i as isize)
                .cast::<uint64>(),
            j,
            &raw mut vp,
            &raw mut vm,
            mmShift,
        );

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
        } else if q < 63 {
            /* TODO(ulfjack):Use a tighter bound here. */
            /*
             * We need to compute min(ntz(mv), pow5Factor(mv) - e2) >= q - 1
             */
            /* <=> ntz(mv) >= q - 1 && pow5Factor(mv) - e2 >= q - 1 */
            /* <=> ntz(mv) >= q - 1 (e2 is negative and -e2 >= q) */
            /* <=> (mv & ((1 << (q - 1)) - 1)) == 0 */

            /*
             * We also need to make sure that the left shift does not
             * overflow.
             */
            vrIsTrailingZeros = multipleOfPowerOf2(mv, q - 1);
        }
    }

    /*
     * Step 4: Find the shortest decimal representation in the interval of
     * legal representations.
     */
    let mut removed: uint32 = 0;
    let mut lastRemovedDigit: uint8 = 0;
    let output: uint64;

    /* On average, we remove ~2 digits. */
    if vmIsTrailingZeros || vrIsTrailingZeros {
        /* General case, which happens rarely (~0.7%). */
        loop {
            let vpDiv10: uint64 = div10(vp);
            let vmDiv10: uint64 = div10(vm);

            if vpDiv10 <= vmDiv10 {
                break;
            }

            let vmMod10: uint32 = vm.wrapping_sub((10 as uint64).wrapping_mul(vmDiv10)) as uint32;
            let vrDiv10: uint64 = div10(vr);
            let vrMod10: uint32 = vr.wrapping_sub((10 as uint64).wrapping_mul(vrDiv10)) as uint32;

            vmIsTrailingZeros &= vmMod10 == 0;
            vrIsTrailingZeros &= lastRemovedDigit == 0;
            lastRemovedDigit = vrMod10 as uint8;
            vr = vrDiv10;
            vp = vpDiv10;
            vm = vmDiv10;
            removed += 1;
        }

        if vmIsTrailingZeros {
            loop {
                let vmDiv10: uint64 = div10(vm);
                let vmMod10: uint32 =
                    vm.wrapping_sub((10 as uint64).wrapping_mul(vmDiv10)) as uint32;

                if vmMod10 != 0 {
                    break;
                }

                let vpDiv10: uint64 = div10(vp);
                let vrDiv10: uint64 = div10(vr);
                let vrMod10: uint32 =
                    vr.wrapping_sub((10 as uint64).wrapping_mul(vrDiv10)) as uint32;

                vrIsTrailingZeros &= lastRemovedDigit == 0;
                lastRemovedDigit = vrMod10 as uint8;
                vr = vrDiv10;
                vp = vpDiv10;
                vm = vmDiv10;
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
                as uint64,
        );
    } else {
        /*
         * Specialized for the common case (~99.3%). Percentages below are
         * relative to this.
         */
        let mut roundUp: bool = false;
        let vpDiv100: uint64 = div100(vp);
        let vmDiv100: uint64 = div100(vm);

        if vpDiv100 > vmDiv100 {
            /* Optimization:remove two digits at a time(~86.2 %). */
            let vrDiv100: uint64 = div100(vr);
            let vrMod100: uint32 =
                vr.wrapping_sub((100 as uint64).wrapping_mul(vrDiv100)) as uint32;

            roundUp = vrMod100 >= 50;
            vr = vrDiv100;
            vp = vpDiv100;
            vm = vmDiv100;
            removed += 2;
        }

        /*----
         * Loop iterations below (approximately), without optimization
         * above:
         *
         * 0: 0.03%, 1: 13.8%, 2: 70.6%, 3: 14.0%, 4: 1.40%, 5: 0.14%,
         * 6+: 0.02%
         *
         * Loop iterations below (approximately), with optimization
         * above:
         *
         * 0: 70.6%, 1: 27.8%, 2: 1.40%, 3: 0.14%, 4+: 0.02%
         *----
         */
        loop {
            let vpDiv10: uint64 = div10(vp);
            let vmDiv10: uint64 = div10(vm);

            if vpDiv10 <= vmDiv10 {
                break;
            }

            let vrDiv10: uint64 = div10(vr);
            let vrMod10: uint32 = vr.wrapping_sub((10 as uint64).wrapping_mul(vrDiv10)) as uint32;

            roundUp = vrMod10 >= 5;
            vr = vrDiv10;
            vp = vpDiv10;
            vm = vmDiv10;
            removed += 1;
        }

        /*
         * We need to take vr + 1 if vr is outside bounds or we need to round
         * up.
         */
        output = vr.wrapping_add((vr == vm || roundUp) as uint64);
    }

    let exp: int32 = (e10 as uint32).wrapping_add(removed) as int32;

    /* uninitialized in the C */
    let mut fd: floating_decimal_64 = floating_decimal_64 {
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
unsafe fn to_chars_df(v: floating_decimal_64, olength: uint32, result: *mut c_char) -> c_int {
    /* Step 5: Print the decimal representation. */
    let mut index: c_int = 0;

    let mut output: uint64 = v.mantissa;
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
        /* won't need more than this many 0s */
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
         * there can be no more than 16 output digits in this form, otherwise
         * we would not choose fixed-point output.
         */
        Assert!(exp < 16 && (exp as uint32).wrapping_add(olength) <= 16);
        memset(result as *mut c_void, b'0' as c_int, 16);
    }

    /*
     * We prefer 32-bit operations, even on 64-bit platforms. We have at most
     * 17 digits, and uint32 can store 9 digits. If output doesn't fit into
     * uint32, we cut off 8 digits, so the rest will fit into uint32.
     */
    if (output >> 32) != 0 {
        /* Expensive 64-bit division. */
        let q: uint64 = div1e8(output);
        let mut output2: uint32 =
            output.wrapping_sub((100000000 as uint64).wrapping_mul(q)) as uint32;
        let c: uint32 = output2 % 10000;

        output = q;
        output2 /= 10000;

        let d: uint32 = output2 % 10000;
        let c0: uint32 = (c % 100) << 1;
        let c1: uint32 = (c / 100) << 1;
        let d0: uint32 = (d % 100) << 1;
        let d1: uint32 = (d / 100) << 1;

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
        memcpy(
            result.offset(index as isize + olength as isize - i as isize - 6) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(d0 as usize) as *const c_void,
            2,
        );
        memcpy(
            result.offset(index as isize + olength as isize - i as isize - 8) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(d1 as usize) as *const c_void,
            2,
        );
        i += 8;
    }

    let mut output2: uint32 = output as uint32;

    while output2 >= 10000 {
        let c: uint32 = output2 - 10000 * (output2 / 10000);
        let c0: uint32 = (c % 100) << 1;
        let c1: uint32 = (c / 100) << 1;

        output2 /= 10000;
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
    if output2 >= 100 {
        let c: uint32 = (output2 % 100) << 1;

        output2 /= 100;
        memcpy(
            result.offset(index as isize + olength as isize - i as isize - 2) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(c as usize) as *const c_void,
            2,
        );
        i += 2;
    }
    if output2 >= 10 {
        let c: uint32 = output2 << 1;

        memcpy(
            result.offset(index as isize + olength as isize - i as isize - 2) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(c as usize) as *const c_void,
            2,
        );
    } else {
        *result.offset(index as isize) = (b'0' as uint32 + output2) as c_char;
    }

    if index == 1 {
        /*
         * nexp is 1..15 here, representing the number of digits before the
         * point. A value of 16 is not possible because we switch to
         * scientific notation when the display exponent reaches 15.
         */
        Assert!(nexp < 16);
        /* gcc only seems to want to optimize memmove for small 2^n */
        if nexp & 8 != 0 {
            memmove(
                result.offset(index as isize - 1) as *mut c_void,
                result.offset(index as isize) as *const c_void,
                8,
            );
            index += 8;
        }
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
unsafe fn to_chars(v: floating_decimal_64, sign: bool, result: *mut c_char) -> c_int {
    /* Step 5: Print the decimal representation. */
    let mut index: c_int = 0;

    let mut output: uint64 = v.mantissa;
    let mut olength: uint32 = decimalLength(output);
    /* int32 + uint32 - int is computed in uint32 */
    let mut exp: int32 = (v.exponent as uint32).wrapping_add(olength).wrapping_sub(1) as int32;

    if sign {
        *result.offset(index as isize) = b'-' as c_char;
        index += 1;
    }

    /*
     * The thresholds for fixed-point output are chosen to match printf
     * defaults. Beware that both the code of to_chars_df and the value of
     * DOUBLE_SHORTEST_DECIMAL_LEN are sensitive to these thresholds.
     */
    if exp >= -4 && exp < 15 {
        return to_chars_df(v, olength, result.offset(index as isize)) + sign as c_int;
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
            let q: uint64 = div10(output);
            let r: uint32 = output.wrapping_sub((10 as uint64).wrapping_mul(q)) as uint32;

            if r != 0 {
                break;
            }
            output = q;
            olength -= 1;
        }
    }

    /*----
     * Print the decimal digits.
     *
     * The following code is equivalent to:
     *
     * for (uint32 i = 0; i < olength - 1; ++i) {
     *   const uint32 c = output % 10; output /= 10;
     *   result[index + olength - i] = (char) ('0' + c);
     * }
     * result[index] = '0' + output % 10;
     *----
     */

    let mut i: uint32 = 0;

    /*
     * We prefer 32-bit operations, even on 64-bit platforms. We have at most
     * 17 digits, and uint32 can store 9 digits. If output doesn't fit into
     * uint32, we cut off 8 digits, so the rest will fit into uint32.
     */
    if (output >> 32) != 0 {
        /* Expensive 64-bit division. */
        let q: uint64 = div1e8(output);
        let mut output2: uint32 =
            output.wrapping_sub((100000000 as uint64).wrapping_mul(q)) as uint32;

        output = q;

        let c: uint32 = output2 % 10000;

        output2 /= 10000;

        let d: uint32 = output2 % 10000;
        let c0: uint32 = (c % 100) << 1;
        let c1: uint32 = (c / 100) << 1;
        let d0: uint32 = (d % 100) << 1;
        let d1: uint32 = (d / 100) << 1;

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
        memcpy(
            result.offset(index as isize + olength as isize - i as isize - 5) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(d0 as usize) as *const c_void,
            2,
        );
        memcpy(
            result.offset(index as isize + olength as isize - i as isize - 7) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(d1 as usize) as *const c_void,
            2,
        );
        i += 8;
    }

    let mut output2: uint32 = output as uint32;

    while output2 >= 10000 {
        let c: uint32 = output2 - 10000 * (output2 / 10000);

        output2 /= 10000;

        let c0: uint32 = (c % 100) << 1;
        let c1: uint32 = (c / 100) << 1;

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
    if output2 >= 100 {
        let c: uint32 = (output2 % 100) << 1;

        output2 /= 100;
        memcpy(
            result.offset(index as isize + olength as isize - i as isize - 1) as *mut c_void,
            DIGIT_TABLE.as_ptr().add(c as usize) as *const c_void,
            2,
        );
        i += 2;
    }
    if output2 >= 10 {
        let c: uint32 = output2 << 1;

        /*
         * We can't use memcpy here: the decimal dot goes between these two
         * digits.
         */
        *result.offset(index as isize + olength as isize - i as isize) =
            *DIGIT_TABLE.as_ptr().add(c as usize + 1);
        *result.offset(index as isize) = *DIGIT_TABLE.as_ptr().add(c as usize);
    } else {
        *result.offset(index as isize) = (b'0' as uint32 + output2) as c_char;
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

    if exp >= 100 {
        let c: int32 = exp % 10;

        memcpy(
            result.offset(index as isize) as *mut c_void,
            DIGIT_TABLE.as_ptr().offset(2 * (exp / 10) as isize) as *const c_void,
            2,
        );
        *result.offset(index as isize + 2) = (b'0' as c_int + c) as c_char;
        index += 3;
    } else {
        memcpy(
            result.offset(index as isize) as *mut c_void,
            DIGIT_TABLE.as_ptr().offset(2 * exp as isize) as *const c_void,
            2,
        );
        index += 2;
    }

    index
}

#[inline(always)]
unsafe fn d2d_small_int(
    ieeeMantissa: uint64,
    ieeeExponent: uint32,
    v: *mut floating_decimal_64,
) -> bool {
    /* ieeeExponent is at most 2047 */
    let e2: int32 = ieeeExponent as int32 - DOUBLE_BIAS - DOUBLE_MANTISSA_BITS;

    /*
     * Avoid using multiple "return false;" here since it tends to provoke the
     * compiler into inlining multiple copies of d2d, which is undesirable.
     */

    if e2 >= -DOUBLE_MANTISSA_BITS && e2 <= 0 {
        /*----
         * Since 2^52 <= m2 < 2^53 and 0 <= -e2 <= 52:
         *   1 <= f = m2 / 2^-e2 < 2^53.
         *
         * Test if the lower -e2 bits of the significand are 0, i.e. whether
         * the fraction is 0. We can use ieeeMantissa here, since the implied
         * 1 bit can never be tested by this; the implied 1 can only be part
         * of a fraction if e2 < -DOUBLE_MANTISSA_BITS which we already
         * checked. (e.g. 0.5 gives ieeeMantissa == 0 and e2 == -53)
         */
        let mask: uint64 = ((1 as uint64) << -e2).wrapping_sub(1);
        let fraction: uint64 = ieeeMantissa & mask;

        if fraction == 0 {
            /*----
             * f is an integer in the range [1, 2^53).
             * Note: mantissa might contain trailing (decimal) 0's.
             * Note: since 2^53 < 10^16, there is no need to adjust
             * decimalLength().
             */
            let m2: uint64 = ((1 as uint64) << DOUBLE_MANTISSA_BITS) | ieeeMantissa;

            (*v).mantissa = m2 >> -e2;
            (*v).exponent = 0;
            return true;
        }
    }

    false
}

/*
 * Store the shortest decimal representation of the given double as an
 * UNTERMINATED string in the caller's supplied buffer (which must be at least
 * DOUBLE_SHORTEST_DECIMAL_LEN-1 bytes long).
 *
 * Returns the number of bytes stored.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn double_to_shortest_decimal_bufn(f: f64, result: *mut c_char) -> c_int {
    /*
     * Step 1: Decode the floating-point number, and unify normalized and
     * subnormal cases.
     */
    let bits: uint64 = double_to_bits(f);

    /* Decode bits into sign, mantissa, and exponent. */
    let ieeeSign: bool = ((bits >> (DOUBLE_MANTISSA_BITS + DOUBLE_EXPONENT_BITS)) & 1) != 0;
    let ieeeMantissa: uint64 = bits & (((1 as uint64) << DOUBLE_MANTISSA_BITS) - 1);
    /* the unsigned int mask is converted to uint64 for the & */
    let ieeeExponent: uint32 = ((bits >> DOUBLE_MANTISSA_BITS)
        & (((1 as c_uint) << DOUBLE_EXPONENT_BITS) - 1) as uint64)
        as uint32;

    /* Case distinction; exit early for the easy cases. */
    if ieeeExponent == (((1 as c_uint) << DOUBLE_EXPONENT_BITS) - 1)
        || (ieeeExponent == 0 && ieeeMantissa == 0)
    {
        return copy_special_str(result, ieeeSign, ieeeExponent != 0, ieeeMantissa != 0);
    }

    /* uninitialized in the C */
    let mut v: floating_decimal_64 = floating_decimal_64 {
        mantissa: 0,
        exponent: 0,
    };
    let isSmallInt: bool = d2d_small_int(ieeeMantissa, ieeeExponent, &raw mut v);

    if !isSmallInt {
        v = d2d(ieeeMantissa, ieeeExponent);
    }

    to_chars(v, ieeeSign, result)
}

/*
 * Store the shortest decimal representation of the given double as a
 * null-terminated string in the caller's supplied buffer (which must be at
 * least DOUBLE_SHORTEST_DECIMAL_LEN bytes long).
 *
 * Returns the string length.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn double_to_shortest_decimal_buf(f: f64, result: *mut c_char) -> c_int {
    let index: c_int = double_to_shortest_decimal_bufn(f, result);

    /* Terminate the string. */
    Assert!(index < DOUBLE_SHORTEST_DECIMAL_LEN as c_int);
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
pub unsafe extern "C" fn double_to_shortest_decimal(f: f64) -> *mut c_char {
    let result: *mut c_char = palloc(DOUBLE_SHORTEST_DECIMAL_LEN as Size) as *mut c_char;

    double_to_shortest_decimal_buf(f, result);
    result
}
