/*---------------------------------------------------------------------------
 *
 * Ryu floating-point output for double precision.
 *
 * Portions Copyright (c) 2018-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/common/d2s_intrinsics.rs
 *
 * Twins of the inline functions of d2s_intrinsics.h, the private header
 * that d2s.c includes ("d2s_intrinsics.h", from this directory).  No other
 * C file includes it, so its twins live here, beside the port that uses
 * them, rather than in pg_sys; the header stays for the C file, which the
 * frontend programs compile (port/DECISIONS.md, 3).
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

use pg_sys::*;

use crate::ryu_common::RYU_32_BIT_PLATFORM;

/*
 * #if defined(HAS_64_BIT_INTRINSICS)
 *
 * #include <intrin.h>
 *
 * static inline uint64
 * umul128(const uint64 a, const uint64 b, uint64 *const productHi)
 * {
 *     return _umul128(a, b, productHi);
 * }
 *
 * static inline uint64
 * shiftright128(const uint64 lo, const uint64 hi, const uint32 dist)
 * {
 *     ... (a comment on the shift values)
 *     Assert(dist < 64);
 *     return __shiftright128(lo, hi, (unsigned char) dist);
 * }
 *
 * #else
 *
 * Not ported: d2s.c defines HAS_64_BIT_INTRINSICS only for MSVC on x64
 * without HAVE_INT128 (`!defined(HAVE_INT128) && defined(_MSC_VER) &&
 * !defined(RYU_ONLY_64_BIT_OPS) && defined(_M_X64)`), a configuration no
 * build of this tree has.  What follows is the header's #else branch.
 */

/*
 * The four products of 32-bit halves cannot overflow 64 bits, nor can the
 * sums (the high half of a 128-bit product); they are written with the
 * wrapping operations of C's unsigned arithmetic all the same.  Used only by
 * umulh, on a 32-bit platform.
 */
#[inline(always)]
pub(crate) unsafe fn umul128(a: uint64, b: uint64, productHi: *mut uint64) -> uint64 {
    /*
     * The casts here help MSVC to avoid calls to the __allmul library
     * function.
     */
    let aLo: uint32 = a as uint32;
    let aHi: uint32 = (a >> 32) as uint32;
    let bLo: uint32 = b as uint32;
    let bHi: uint32 = (b >> 32) as uint32;

    let b00: uint64 = (aLo as uint64).wrapping_mul(bLo as uint64);
    let b01: uint64 = (aLo as uint64).wrapping_mul(bHi as uint64);
    let b10: uint64 = (aHi as uint64).wrapping_mul(bLo as uint64);
    let b11: uint64 = (aHi as uint64).wrapping_mul(bHi as uint64);

    let b00Lo: uint32 = b00 as uint32;
    let b00Hi: uint32 = (b00 >> 32) as uint32;

    let mid1: uint64 = b10.wrapping_add(b00Hi as uint64);
    let mid1Lo: uint32 = mid1 as uint32;
    let mid1Hi: uint32 = (mid1 >> 32) as uint32;

    let mid2: uint64 = b01.wrapping_add(mid1Lo as uint64);
    let mid2Lo: uint32 = mid2 as uint32;
    let mid2Hi: uint32 = (mid2 >> 32) as uint32;

    let pHi: uint64 = b11
        .wrapping_add(mid1Hi as uint64)
        .wrapping_add(mid2Hi as uint64);
    let pLo: uint64 = ((mid2Lo as uint64) << 32).wrapping_add(b00Lo as uint64);

    *productHi = pHi;
    pLo
}

/*
 * Used only by the mulShiftAll of d2s.c's third configuration (no 128-bit
 * type, no intrinsics), which this build does not compile.  The shifts are
 * by 1 to 63 bits, as the Asserts say (dist > 0 makes 64 - dist < 64).
 */
#[cfg_attr(PG_INT128_TYPE, allow(dead_code))]
#[inline(always)]
pub(crate) unsafe fn shiftright128(lo: uint64, hi: uint64, dist: uint32) -> uint64 {
    /* We don't need to handle the case dist >= 64 here (see above). */
    Assert!(dist < 64);
    if !RYU_32_BIT_PLATFORM {
        Assert!(dist > 0);
        (hi << (64 - dist)) | (lo >> dist)
    } else {
        /* Avoid a 64-bit shift by taking advantage of the range of shift values. */
        Assert!(dist >= 32);
        (hi << (64 - dist)) | (((lo >> 32) as uint32 >> (dist - 32)) as uint64)
    }
}

/* #endif							/* // defined(HAS_64_BIT_INTRINSICS) */ */

/*
 * #ifdef RYU_32_BIT_PLATFORM: umulh, and the first definitions of div5,
 * div10, div100 and div1e8 below.
 */

/*  Returns the high 64 bits of the 128-bit product of a and b. */
#[inline(always)]
pub(crate) unsafe fn umulh(a: uint64, b: uint64) -> uint64 {
    /*
     * Reuse the umul128 implementation. Optimizers will likely eliminate the
     * instructions used to compute the low part of the product.
     */
    let mut hi: uint64 = 0;

    umul128(a, b, &raw mut hi);
    hi
}

/*----
 *  On 32-bit platforms, compilers typically generate calls to library
 *  functions for 64-bit divisions, even if the divisor is a constant.
 *
 *  E.g.:
 *  https://bugs.llvm.org/show_bug.cgi?id=37932
 *  https://gcc.gnu.org/bugzilla/show_bug.cgi?id=17958
 *  https://gcc.gnu.org/bugzilla/show_bug.cgi?id=37443
 *
 *  The functions here perform division-by-constant using multiplications
 *  in the same way as 64-bit compilers would do.
 *
 *  NB:
 *  The multipliers and shift values are the ones generated by clang x64
 *  for expressions like x/5, x/10, etc.
 *----
 */

/*
 * Each function below has the two definitions of the header: the one under
 * `#ifdef RYU_32_BIT_PLATFORM` first, then the one under its `#else`, which
 * both 64-bit platforms take.
 */

#[inline(always)]
pub(crate) unsafe fn div5(x: uint64) -> uint64 {
    if RYU_32_BIT_PLATFORM {
        umulh(x, 0xCCCCCCCCCCCCCCCD) >> 2
    } else {
        x / 5
    }
}

#[inline(always)]
pub(crate) unsafe fn div10(x: uint64) -> uint64 {
    if RYU_32_BIT_PLATFORM {
        umulh(x, 0xCCCCCCCCCCCCCCCD) >> 3
    } else {
        x / 10
    }
}

#[inline(always)]
pub(crate) unsafe fn div100(x: uint64) -> uint64 {
    if RYU_32_BIT_PLATFORM {
        umulh(x >> 2, 0x28F5C28F5C28F5C3) >> 2
    } else {
        x / 100
    }
}

#[inline(always)]
pub(crate) unsafe fn div1e8(x: uint64) -> uint64 {
    if RYU_32_BIT_PLATFORM {
        umulh(x, 0xABCC77118461CEFD) >> 26
    } else {
        x / 100000000
    }
}
