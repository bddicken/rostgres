//! Twins of the type and inline functions in src/include/common/int128.h.
//!
//! The header uses the native int128 type when c.h defines HAVE_INT128
//! (USE_NATIVE_INT128), which it does when pg_config.h has PG_INT128_TYPE
//! and the compiler can align it, as every supported compiler can (see
//! pg_add_s64_overflow in common/int.rs).  Otherwise INT128 is a struct of
//! two 64-bit halves.  Both branches are here, chosen by the PG_INT128_TYPE
//! cfg.  The struct's field order follows WORDS_BIGENDIAN, which pg_config.h
//! defines exactly when the target is big-endian.
//!
//! Only the functions ported code uses are twinned so far.

use core::ffi::*;

use crate::*;

/// `typedef int128 INT128;` (USE_NATIVE_INT128)
#[cfg(PG_INT128_TYPE)]
pub type INT128 = i128;

/// ```c
/// typedef struct
/// {
///     uint64      lo;     /* least significant 64 bits, without sign */
///     int64       hi;     /* most significant 64 bits, including sign */
/// } INT128;
/// ```
#[cfg(all(not(PG_INT128_TYPE), target_endian = "little"))]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct INT128 {
    pub lo: uint64, /* least significant 64 bits, without sign */
    pub hi: int64,  /* most significant 64 bits, including sign */
}

/// ```c
/// typedef struct
/// {
///     int64       hi;     /* most significant 64 bits, including sign */
///     uint64      lo;     /* least significant 64 bits, without sign */
/// } INT128;
/// ```
#[cfg(all(not(PG_INT128_TYPE), target_endian = "big"))]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct INT128 {
    pub hi: int64,  /* most significant 64 bits, including sign */
    pub lo: uint64, /* least significant 64 bits, without sign */
}

/// ```c
/// static inline void
/// int128_add_uint64(INT128 *i128, uint64 v)
/// ```
///
/// Add an unsigned int64 value into an INT128 variable.  The native `+=`
/// wraps as the C does under -fwrapv.
#[inline(always)]
pub unsafe fn int128_add_uint64(i128: *mut INT128, v: uint64) {
    #[cfg(PG_INT128_TYPE)]
    {
        *i128 = (*i128).wrapping_add(v as i128);
    }
    #[cfg(not(PG_INT128_TYPE))]
    {
        /*
         * First add the value to the .lo part, then check to see if a carry
         * needs to be propagated into the .hi part.
         */
        let oldlo: uint64 = (*i128).lo;

        (*i128).lo = (*i128).lo.wrapping_add(v);
        (*i128).hi = (*i128)
            .hi
            .wrapping_add(((*i128).lo < oldlo) as c_int as int64);
    }
}

/// `#define INT64_HI_INT32(i64) ((int32) ((i64) >> 32))`
///
/// Extracts the most significant 32 bits of int64 as int32 (arithmetic
/// right shift, as the header asserts).
#[inline(always)]
pub fn INT64_HI_INT32(i64_: int64) -> int32 {
    (i64_ >> 32) as int32
}

/// `#define INT64_LO_UINT32(i64) ((uint32) (i64))`
///
/// Extracts the least significant 32 bits as uint32.  Every caller passes an
/// int64.
#[inline(always)]
pub fn INT64_LO_UINT32(i64_: int64) -> uint32 {
    i64_ as uint32
}

/// ```c
/// static inline void
/// int128_add_int64_mul_int64(INT128 *i128, int64 x, int64 y)
/// ```
///
/// Add the 128-bit product of two int64 values into an INT128 variable.
/// The product of two int64 always fits in 128 bits; the native sum wraps as
/// the C does under -fwrapv.
#[inline(always)]
pub unsafe fn int128_add_int64_mul_int64(i128: *mut INT128, x: int64, y: int64) {
    #[cfg(PG_INT128_TYPE)]
    {
        *i128 = (*i128).wrapping_add((x as i128).wrapping_mul(y as i128));
    }
    #[cfg(not(PG_INT128_TYPE))]
    {
        /* No need to work hard if product must be zero */
        if x != 0 && y != 0 {
            let x_hi: int32 = INT64_HI_INT32(x);
            let x_lo: uint32 = INT64_LO_UINT32(x);
            let y_hi: int32 = INT64_HI_INT32(y);
            let y_lo: uint32 = INT64_LO_UINT32(y);
            let mut tmp: int64;

            /* each product below is of 32-bit terms, so it fits in 64 bits */

            /* the first term */
            (*i128).hi = (*i128).hi.wrapping_add((x_hi as int64) * (y_hi as int64));

            /* the second term: sign-extended with the sign of x */
            tmp = (x_hi as int64) * (y_lo as int64);
            (*i128).hi = (*i128).hi.wrapping_add(INT64_HI_INT32(tmp) as int64);
            int128_add_uint64(i128, (INT64_LO_UINT32(tmp) as uint64) << 32);

            /* the third term: sign-extended with the sign of y */
            tmp = (x_lo as int64) * (y_hi as int64);
            (*i128).hi = (*i128).hi.wrapping_add(INT64_HI_INT32(tmp) as int64);
            int128_add_uint64(i128, (INT64_LO_UINT32(tmp) as uint64) << 32);

            /* the fourth term: always unsigned */
            int128_add_uint64(i128, (x_lo as uint64) * (y_lo as uint64));
        }
    }
}

/// ```c
/// static inline int
/// int128_compare(INT128 x, INT128 y)
/// ```
///
/// Compare two INT128 values, return -1, 0, or +1.
#[inline(always)]
pub fn int128_compare(x: INT128, y: INT128) -> c_int {
    #[cfg(PG_INT128_TYPE)]
    {
        if x < y {
            return -1;
        }
        if x > y {
            return 1;
        }
        0
    }
    #[cfg(not(PG_INT128_TYPE))]
    {
        if x.hi < y.hi {
            return -1;
        }
        if x.hi > y.hi {
            return 1;
        }
        if x.lo < y.lo {
            return -1;
        }
        if x.lo > y.lo {
            return 1;
        }
        0
    }
}

/// ```c
/// static inline INT128
/// int64_to_int128(int64 v)
/// ```
///
/// Widen int64 to INT128.
#[inline(always)]
pub fn int64_to_int128(v: int64) -> INT128 {
    #[cfg(PG_INT128_TYPE)]
    {
        v as INT128
    }
    #[cfg(not(PG_INT128_TYPE))]
    {
        let mut val: INT128 = INT128 { lo: 0, hi: 0 };

        val.lo = v as uint64;
        val.hi = if v < 0 { -1i64 } else { 0i64 };
        val
    }
}

/// ```c
/// static inline int64
/// int128_to_int64(INT128 val)
/// ```
///
/// Convert INT128 to int64 (losing any high-order bits).
#[inline(always)]
pub fn int128_to_int64(val: INT128) -> int64 {
    #[cfg(PG_INT128_TYPE)]
    {
        val as int64
    }
    #[cfg(not(PG_INT128_TYPE))]
    {
        val.lo as int64
    }
}
