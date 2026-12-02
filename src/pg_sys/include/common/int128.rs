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
//! c.h declares the native int128 with pg_attribute_aligned(MAXIMUM_ALIGNOF),
//! so in C an int128 (and an INT128 field of a palloc'd struct such as
//! numeric.c's Int128AggState) is only 8-byte aligned, while Rust's i128
//! needs 16.  The native branches of the twins that take an `INT128 *`
//! therefore read and write through it with read_unaligned/write_unaligned:
//! a plain `*i128` would be undefined behaviour on such a pointer (and traps
//! in builds with debug assertions).  A Rust struct that mirrors a C struct
//! with INT128 fields gets C's alignment with `#[repr(C, packed(8))]`.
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

/// `#define PG_INT128_HI_INT64(i128) ((int64) ((i128) >> 64))` (USE_NATIVE_INT128)
///
/// `#define PG_INT128_HI_INT64(i128) ((i128).hi)` (otherwise)
///
/// The (signed) high 64-bit part.  The native shift is arithmetic.
#[inline(always)]
pub fn PG_INT128_HI_INT64(i128: INT128) -> int64 {
    #[cfg(PG_INT128_TYPE)]
    {
        (i128 >> 64) as int64
    }
    #[cfg(not(PG_INT128_TYPE))]
    {
        i128.hi
    }
}

/// `#define PG_INT128_LO_UINT64(i128) ((uint64) (i128))` (USE_NATIVE_INT128)
///
/// `#define PG_INT128_LO_UINT64(i128) ((i128).lo)` (otherwise)
///
/// The (unsigned) low 64-bit part.
#[inline(always)]
pub fn PG_INT128_LO_UINT64(i128: INT128) -> uint64 {
    #[cfg(PG_INT128_TYPE)]
    {
        i128 as uint64
    }
    #[cfg(not(PG_INT128_TYPE))]
    {
        i128.lo
    }
}

/// ```c
/// static inline INT128
/// make_int128(int64 hi, uint64 lo)
/// ```
///
/// Construct an INT128 from (signed) high and (unsigned) low 64-bit integer
/// parts.  Natively, `(((int128) hi) << 64) + lo`: the shift moves the bit
/// pattern (a negative hi included, as the compilers do), lo is converted to
/// int128 (zero-extended) by the addition, and the sum is in int128.
#[inline(always)]
pub fn make_int128(hi: int64, lo: uint64) -> INT128 {
    #[cfg(PG_INT128_TYPE)]
    {
        ((hi as i128) << 64).wrapping_add(lo as i128)
    }
    #[cfg(not(PG_INT128_TYPE))]
    {
        let mut val: INT128 = INT128 { lo: 0, hi: 0 };

        val.hi = hi;
        val.lo = lo;
        val
    }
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
        i128.write_unaligned(i128.read_unaligned().wrapping_add(v as i128));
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

/// ```c
/// static inline void
/// int128_add_int64(INT128 *i128, int64 v)
/// ```
///
/// Add a signed int64 value into an INT128 variable.  The native `+=`
/// sign-extends v and wraps as the C does under -fwrapv.
#[inline(always)]
pub unsafe fn int128_add_int64(i128: *mut INT128, v: int64) {
    #[cfg(PG_INT128_TYPE)]
    {
        i128.write_unaligned(i128.read_unaligned().wrapping_add(v as i128));
    }
    #[cfg(not(PG_INT128_TYPE))]
    {
        /*
         * This is much like the above except that the carry logic differs for
         * negative v -- we need to subtract 1 from the .hi part if the new .lo
         * value is greater than the old .lo value.  That can be achieved without
         * any branching by adding the sign bit from v (v >> 63 = 0 or -1) to the
         * previous result (for negative v, if the new .lo value is less than the
         * old .lo value, the two terms cancel and we leave the .hi part
         * unchanged, otherwise we subtract 1 from the .hi part).  With modern
         * compilers this often produces machine code identical to the native
         * code.
         */
        let oldlo: uint64 = (*i128).lo;

        /* i128->lo += v: v is converted to uint64 */
        (*i128).lo = (*i128).lo.wrapping_add(v as uint64);
        /* (i128->lo < oldlo) is an int; the sum with v >> 63 is in int64 */
        (*i128).hi = (*i128)
            .hi
            .wrapping_add((((*i128).lo < oldlo) as c_int as int64).wrapping_add(v >> 63));
    }
}

/// ```c
/// static inline void
/// int128_add_int128(INT128 *i128, INT128 v)
/// ```
///
/// Add an INT128 value into an INT128 variable.
#[inline(always)]
pub unsafe fn int128_add_int128(i128: *mut INT128, v: INT128) {
    #[cfg(PG_INT128_TYPE)]
    {
        i128.write_unaligned(i128.read_unaligned().wrapping_add(v));
    }
    #[cfg(not(PG_INT128_TYPE))]
    {
        int128_add_uint64(i128, v.lo);
        (*i128).hi = (*i128).hi.wrapping_add(v.hi);
    }
}

/// ```c
/// static inline void
/// int128_sub_uint64(INT128 *i128, uint64 v)
/// ```
///
/// Subtract an unsigned int64 value from an INT128 variable.
#[inline(always)]
pub unsafe fn int128_sub_uint64(i128: *mut INT128, v: uint64) {
    #[cfg(PG_INT128_TYPE)]
    {
        i128.write_unaligned(i128.read_unaligned().wrapping_sub(v as i128));
    }
    #[cfg(not(PG_INT128_TYPE))]
    {
        /*
         * This is like int128_add_uint64(), except we must propagate a borrow to
         * (subtract 1 from) the .hi part if the new .lo part is greater than the
         * old .lo part.
         */
        let oldlo: uint64 = (*i128).lo;

        (*i128).lo = (*i128).lo.wrapping_sub(v);
        (*i128).hi = (*i128)
            .hi
            .wrapping_sub(((*i128).lo > oldlo) as c_int as int64);
    }
}

/// ```c
/// static inline void
/// int128_sub_int64(INT128 *i128, int64 v)
/// ```
///
/// Subtract a signed int64 value from an INT128 variable.
#[inline(always)]
pub unsafe fn int128_sub_int64(i128: *mut INT128, v: int64) {
    #[cfg(PG_INT128_TYPE)]
    {
        i128.write_unaligned(i128.read_unaligned().wrapping_sub(v as i128));
    }
    #[cfg(not(PG_INT128_TYPE))]
    {
        /* Like int128_add_int64() with the sign of v inverted */
        let oldlo: uint64 = (*i128).lo;

        (*i128).lo = (*i128).lo.wrapping_sub(v as uint64);
        (*i128).hi = (*i128)
            .hi
            .wrapping_sub((((*i128).lo > oldlo) as c_int as int64).wrapping_add(v >> 63));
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
        i128.write_unaligned(
            i128.read_unaligned()
                .wrapping_add((x as i128).wrapping_mul(y as i128)),
        );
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
/// static inline void
/// int128_sub_int64_mul_int64(INT128 *i128, int64 x, int64 y)
/// ```
///
/// Subtract the 128-bit product of two int64 values from an INT128 variable.
#[inline(always)]
pub unsafe fn int128_sub_int64_mul_int64(i128: *mut INT128, x: int64, y: int64) {
    #[cfg(PG_INT128_TYPE)]
    {
        i128.write_unaligned(
            i128.read_unaligned()
                .wrapping_sub((x as i128).wrapping_mul(y as i128)),
        );
    }
    #[cfg(not(PG_INT128_TYPE))]
    {
        /* As above, except subtract the 128-bit product */
        if x != 0 && y != 0 {
            let x_hi: int32 = INT64_HI_INT32(x);
            let x_lo: uint32 = INT64_LO_UINT32(x);
            let y_hi: int32 = INT64_HI_INT32(y);
            let y_lo: uint32 = INT64_LO_UINT32(y);
            let mut tmp: int64;

            /* the first term */
            (*i128).hi = (*i128).hi.wrapping_sub((x_hi as int64) * (y_hi as int64));

            /* the second term: sign-extended with the sign of x */
            tmp = (x_hi as int64) * (y_lo as int64);
            (*i128).hi = (*i128).hi.wrapping_sub(INT64_HI_INT32(tmp) as int64);
            int128_sub_uint64(i128, (INT64_LO_UINT32(tmp) as uint64) << 32);

            /* the third term: sign-extended with the sign of y */
            tmp = (x_lo as int64) * (y_hi as int64);
            (*i128).hi = (*i128).hi.wrapping_sub(INT64_HI_INT32(tmp) as int64);
            int128_sub_uint64(i128, (INT64_LO_UINT32(tmp) as uint64) << 32);

            /* the fourth term: always unsigned */
            int128_sub_uint64(i128, (x_lo as uint64) * (y_lo as uint64));
        }
    }
}

/// ```c
/// static inline void
/// int128_div_mod_int32(INT128 *i128, int32 v, int32 *remainder)
/// ```
///
/// Divide an INT128 variable by a signed int32 value, returning the quotient
/// and remainder.  The remainder will have the same sign as *i128.
///
/// Note: This provides no protection against dividing by 0, or dividing
/// INT128_MIN by -1, which overflows.  It is the caller's responsibility to
/// guard against those.  (Natively both are undefined in C; the twin's
/// wrapping_div still traps on 0, and gives INT128_MIN for INT128_MIN / -1.)
#[inline(always)]
pub unsafe fn int128_div_mod_int32(i128: *mut INT128, v: int32, remainder: *mut int32) {
    #[cfg(PG_INT128_TYPE)]
    {
        let old_i128: i128 = i128.read_unaligned();

        /* *i128 /= v: v is converted to int128 */
        i128.write_unaligned(old_i128.wrapping_div(v as i128));
        *remainder = old_i128.wrapping_sub(i128.read_unaligned().wrapping_mul(v as i128)) as int32;
    }
    #[cfg(not(PG_INT128_TYPE))]
    {
        /*
         * To avoid any intermediate values overflowing (as happens if INT64_MIN
         * is divided by -1), we first compute the quotient abs(*i128) / abs(v)
         * using unsigned 64-bit arithmetic, and then fix the signs up at the end.
         *
         * The quotient is computed using the short division algorithm described
         * in Knuth volume 2, section 4.3.1 exercise 16 (cf. div_var_int() in
         * numeric.c).  Since the absolute value of the divisor is known to be at
         * most 2^31, the remainder carried from one digit to the next is at most
         * 2^31 - 1, and so there is no danger of overflow when this is combined
         * with the next digit (a 32-bit unsigned integer).
         */
        let mut n_hi: uint64;
        let mut n_lo: uint64;
        let d: uint32;
        let mut q: uint64;
        let mut r: uint64;
        let mut tmp: uint64;

        /* numerator: absolute value of *i128 */
        if (*i128).hi < 0 {
            n_hi = 0u64.wrapping_sub((*i128).hi as uint64);
            n_lo = 0u64.wrapping_sub((*i128).lo);
            if n_lo != 0 {
                n_hi = n_hi.wrapping_sub(1);
            }
        } else {
            n_hi = (*i128).hi as uint64;
            n_lo = (*i128).lo;
        }

        /* denominator: absolute value of v (the int is converted to uint32) */
        d = crate::libc::abs(v) as uint32;

        /* quotient and remainder of high 64 bits */
        q = n_hi / d as uint64;
        r = n_hi % d as uint64;
        n_hi = q;

        /* quotient and remainder of next 32 bits (upper half of n_lo) */
        tmp = (r << 32).wrapping_add(n_lo >> 32);
        q = tmp / d as uint64;
        r = tmp % d as uint64;

        /* quotient and remainder of last 32 bits (lower half of n_lo) */
        tmp = (r << 32).wrapping_add(n_lo as uint32 as uint64);
        n_lo = q << 32;
        q = tmp / d as uint64;
        r = tmp % d as uint64;
        n_lo = n_lo.wrapping_add(q);

        /* final remainder should have the same sign as *i128 */
        *remainder = if (*i128).hi < 0 {
            0u64.wrapping_sub(r) as int32
        } else {
            r as int32
        };

        /* store the quotient in *i128, negating it if necessary */
        if ((*i128).hi < 0) != (v < 0) {
            n_hi = 0u64.wrapping_sub(n_hi);
            n_lo = 0u64.wrapping_sub(n_lo);
            if n_lo != 0 {
                n_hi = n_hi.wrapping_sub(1);
            }
        }
        (*i128).hi = n_hi as int64;
        (*i128).lo = n_lo;
    }
}

/// ```c
/// static inline bool
/// int128_is_zero(INT128 x)
/// ```
///
/// Test if an INT128 value is zero.
#[inline(always)]
pub fn int128_is_zero(x: INT128) -> bool {
    #[cfg(PG_INT128_TYPE)]
    {
        x == 0
    }
    #[cfg(not(PG_INT128_TYPE))]
    {
        x.hi == 0 && x.lo == 0
    }
}

/// ```c
/// static inline int
/// int128_sign(INT128 x)
/// ```
///
/// Return the sign of an INT128 value (returns -1, 0, or +1).
#[inline(always)]
pub fn int128_sign(x: INT128) -> c_int {
    #[cfg(PG_INT128_TYPE)]
    {
        if x < 0 {
            return -1;
        }
        if x > 0 {
            return 1;
        }
        0
    }
    #[cfg(not(PG_INT128_TYPE))]
    {
        if x.hi < 0 {
            return -1;
        }
        if x.hi > 0 {
            return 1;
        }
        if x.lo > 0 {
            return 1;
        }
        0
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
