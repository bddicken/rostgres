/*---------------------------------------------------------------------------
 *
 * Common routines for Ryu floating-point output.
 *
 * Portions Copyright (c) 2018-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/common/ryu_common.rs
 *
 * Twins of the macros and inline functions of ryu_common.h, the private
 * header that d2s.c and f2s.c include ("ryu_common.h", from this
 * directory).  No other C file includes it, so its twins live here, beside
 * the two ports that use them, rather than in pg_sys; the header stays for
 * the C files, which the frontend programs compile (port/DECISIONS.md, 3).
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
 *---------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::size_of;

use pg_sys::libc::memcpy;
use pg_sys::*;

/*
 * Upstream Ryu's output is always the shortest possible. But we adjust that
 * slightly to improve portability: we avoid outputting the exact midpoint
 * value between two representable floats, since that relies on the reader
 * getting the round-to-even rule correct, which seems to be the common
 * failure mode.
 *
 * Defining this to 1 would restore the upstream behavior.
 */
/*
 * `#define STRICTLY_SHORTEST 0`, tested with `#if` in d2s.c and f2s.c.  A
 * constant: the ports test it with a plain `if`, so that the code of both
 * branches is compiled and the one the C does not take is folded away.
 */
pub(crate) const STRICTLY_SHORTEST: bool = false;

/*
 * #if SIZEOF_SIZE_T < 8
 * #define RYU_32_BIT_PLATFORM
 * #endif
 *
 * SIZEOF_SIZE_T is a value in pg_config.h, not a defined-or-not symbol, so
 * the test is a constant on the size of size_t, which is what it measures
 * (as pg_sys's strtoi64 twin does for SIZEOF_LONG).  The code under
 * `#ifdef RYU_32_BIT_PLATFORM` is ported as the `true` branch of an `if` on
 * this constant; both 64-bit platforms take the `false` one.
 */
pub(crate) const RYU_32_BIT_PLATFORM: bool = size_of::<usize>() < 8;

/*  Returns e == 0 ? 1 : ceil(log_2(5^e)). */
/* the uint32 product wraps as C's unsigned arithmetic does */
#[inline(always)]
pub(crate) unsafe fn pow5bits(e: int32) -> uint32 {
    /*
     * This approximation works up to the point that the multiplication
     * overflows at e = 3529.
     *
     * If the multiplication were done in 64 bits, it would fail at 5^4004
     * which is just greater than 2^9297.
     */
    Assert!(e >= 0);
    Assert!(e <= 3528);
    ((e as uint32).wrapping_mul(1217359) >> 19).wrapping_add(1)
}

/*  Returns floor(log_10(2^e)). */
#[inline(always)]
pub(crate) unsafe fn log10Pow2(e: int32) -> int32 {
    /*
     * The first value this approximation fails for is 2^1651 which is just
     * greater than 10^297.
     */
    Assert!(e >= 0);
    Assert!(e <= 1650);
    ((e as uint32).wrapping_mul(78913) >> 18) as int32
}

/*  Returns floor(log_10(5^e)). */
#[inline(always)]
pub(crate) unsafe fn log10Pow5(e: int32) -> int32 {
    /*
     * The first value this approximation fails for is 5^2621 which is just
     * greater than 10^1832.
     */
    Assert!(e >= 0);
    Assert!(e <= 2620);
    ((e as uint32).wrapping_mul(732923) >> 20) as int32
}

/*
 * `result + sign` and `sign + 8` convert the bool to int (0 or 1), as the
 * C's usual arithmetic conversions do.
 */
#[inline(always)]
pub(crate) unsafe fn copy_special_str(
    result: *mut c_char,
    sign: bool,
    exponent: bool,
    mantissa: bool,
) -> c_int {
    if mantissa {
        memcpy(result as *mut c_void, c"NaN".as_ptr() as *const c_void, 3);
        return 3;
    }
    if sign {
        *result.add(0) = b'-' as c_char;
    }
    if exponent {
        memcpy(
            result.offset(sign as c_int as isize) as *mut c_void,
            c"Infinity".as_ptr() as *const c_void,
            8,
        );
        return sign as c_int + 8;
    }
    *result.offset(sign as c_int as isize) = b'0' as c_char;
    sign as c_int + 1
}

#[inline(always)]
pub(crate) unsafe fn float_to_bits(f: f32) -> uint32 {
    let mut bits: uint32 = 0;

    memcpy(
        &raw mut bits as *mut c_void,
        &raw const f as *const c_void,
        size_of::<f32>(),
    );
    bits
}

#[inline(always)]
pub(crate) unsafe fn double_to_bits(d: f64) -> uint64 {
    let mut bits: uint64 = 0;

    memcpy(
        &raw mut bits as *mut c_void,
        &raw const d as *const c_void,
        size_of::<f64>(),
    );
    bits
}
