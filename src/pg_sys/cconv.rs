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

use core::ffi::c_int;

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
