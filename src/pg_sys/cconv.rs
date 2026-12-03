//! Conversions that C leaves undefined but compiled C still performs.
//!
//! `(int) d` for a double that is NaN or outside the range of int is
//! undefined behaviour in C.  The compiled code still produces a value, and
//! which value depends on the CPU's conversion instruction, so it is part of
//! what a given build of PostgreSQL observably does.  Rust's `as` defines the
//! result (saturating, NaN gives 0), which is what arm64 does and not what
//! x86-64 does.
//!
//! Use these only where an out-of-range value can actually reach the
//! conversion; everywhere else write `d as c_int` (RULES.md, section 5).

use core::ffi::{c_int, c_long};

/// `(int) d`, with the result the C compiler's code gives on this CPU when
/// `d` is NaN or out of range.
///
/// * x86-64 (`cvttsd2si`): INT_MIN, the "integer indefinite" value.
/// * arm64 (`fcvtzs`): saturates to INT_MIN or INT_MAX; NaN gives 0.
#[inline(always)]
pub fn double_to_int_as_c(d: f64) -> c_int {
    #[cfg(target_arch = "x86_64")]
    {
        /* in range exactly when the truncated value fits in an int */
        if d > -2147483649.0 && d < 2147483648.0 {
            d as c_int
        } else {
            c_int::MIN
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        d as c_int
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        compile_error!("double_to_int_as_c: say what this CPU's conversion instruction does")
    }
}

/// `(long) d`, with the result the C compiler's code gives on this CPU when
/// `d` is NaN or out of range.  `long` is 64 bits on every supported
/// platform but Windows, which has no twin here.
///
/// * x86-64 (`cvttsd2si` with a 64-bit destination): LONG_MIN, the
///   "integer indefinite" value.
/// * arm64 (`fcvtzs`): saturates to LONG_MIN or LONG_MAX; NaN gives 0.
#[inline(always)]
pub fn double_to_long_as_c(d: f64) -> c_long {
    const _: () = assert!(size_of::<c_long>() == 8);
    #[cfg(target_arch = "x86_64")]
    {
        /*
         * in range exactly when the truncated value fits in a long: no
         * double lies strictly between -2^63 - 2048 and -2^63
         */
        if d >= -9223372036854775808.0 && d < 9223372036854775808.0 {
            d as c_long
        } else {
            c_long::MIN
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        d as c_long
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        compile_error!("double_to_long_as_c: say what this CPU's conversion instruction does")
    }
}

/// `(int64) d`, with the result the C compiler's code gives on this CPU when
/// `d` is NaN or out of range.
///
/// * x86-64 (`cvttsd2si` with a 64-bit destination): INT64_MIN, the
///   "integer indefinite" value.
/// * arm64 (`fcvtzs`): saturates to INT64_MIN or INT64_MAX; NaN gives 0.
#[inline(always)]
pub fn double_to_int64_as_c(d: f64) -> crate::int64 {
    #[cfg(target_arch = "x86_64")]
    {
        /* in range exactly when the truncated value fits in an int64 */
        if d >= -9223372036854775808.0 && d < 9223372036854775808.0 {
            d as crate::int64
        } else {
            crate::int64::MIN
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        d as crate::int64
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        compile_error!("double_to_int64_as_c: say what this CPU's conversion instruction does")
    }
}

/// `(uint32) d`, with the result the C compiler's code gives on this CPU when
/// `d` is NaN or out of range.
///
/// * x86-64: without AVX-512 there is no unsigned conversion instruction,
///   so compilers emit `cvttsd2si` with a 64-bit destination and keep the
///   low 32 bits: a value inside the int64 range is reduced modulo 2^32
///   (4294967296.0 gives 0, -1.0 gives 4294967295), and NaN or a value
///   outside the int64 range gives the low half of the "integer
///   indefinite" value, 0.
/// * arm64 (`fcvtzu`): saturates to 0 or UINT32_MAX; NaN gives 0.
#[inline(always)]
pub fn double_to_uint32_as_c(d: f64) -> crate::uint32 {
    #[cfg(target_arch = "x86_64")]
    {
        if d >= -9223372036854775808.0 && d < 9223372036854775808.0 {
            (d as crate::int64) as crate::uint32
        } else {
            0
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        d as crate::uint32
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        compile_error!("double_to_uint32_as_c: say what this CPU's conversion instruction does")
    }
}
