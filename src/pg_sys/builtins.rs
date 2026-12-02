//! Compiler builtins that ported C calls directly.
//!
//! Each is guarded by the `HAVE__BUILTIN_...` symbol of pg_config.h that
//! the C tests (CONFIG_CFGS in build.rs).

use core::ffi::*;

/// `__builtin_frame_address(0)`: the address of the frame of the function
/// in which it is written.  Used by utils/misc/stack_depth.c under
/// HAVE__BUILTIN_FRAME_ADDRESS, as the reference point for its measure of
/// the stack's depth.
///
/// Rust has no stable way to ask for its own frame address, and the frame
/// pointer register cannot be read instead: Rust omits frame pointers on
/// x86-64 and in leaf functions on arm64, where the register then holds the
/// caller's frame or anything else.  The twin reads the stack pointer and
/// returns the address that the standard prologue would give the frame
/// pointer of a function entered with that stack pointer: on arm64
/// (`stp x29, x30, [sp, #-16]!; mov x29, sp`) the stack pointer less 16, on
/// x86-64 (`push rbp; mov rbp, rsp`) the stack pointer less 8.  So in a
/// function that allocates no stack of its own, which is what the C's
/// set_stack_base() and stack_is_too_deep() compile to, the value is the
/// C's exactly.  In a function with a frame the value lies that much lower,
/// inside the function's own frame.
///
/// Only level 0 exists, written `__builtin_frame_address::<0>()`; another
/// level does not compile.  The twin must be inlined into the function
/// whose frame it measures, hence `inline(always)`.  A platform without a
/// branch here fails to compile.
#[inline(always)]
pub fn __builtin_frame_address<const LEVEL: c_uint>() -> *mut c_void {
    const { assert!(LEVEL == 0, "only __builtin_frame_address(0) has a twin") };
    let sp: *mut c_char;
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: reads the stack pointer and nothing else.
        unsafe {
            core::arch::asm!("mov {}, sp", out(reg) sp, options(nomem, nostack, preserves_flags));
        }
        sp.wrapping_sub(16).cast()
    }
    #[cfg(target_arch = "x86_64")]
    {
        // SAFETY: reads the stack pointer and nothing else.
        unsafe {
            core::arch::asm!("mov {}, rsp", out(reg) sp, options(nomem, nostack, preserves_flags));
        }
        sp.wrapping_sub(8).cast()
    }
}
