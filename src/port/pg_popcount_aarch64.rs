/*-------------------------------------------------------------------------
 *
 * pg_popcount_aarch64.rs
 *	  Holds the AArch64 popcount implementations.
 *
 * Copyright (c) 2025-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/port/pg_popcount_aarch64.rs
 *
 * Ported from pg_popcount_aarch64.c.  The C file stays in the tree for the
 * frontend programs that compile it (port/DECISIONS.md, 3); the server
 * links this port.
 *
 * USE_NEON is c.h's, from the compiler's target (defined(__aarch64__) &&
 * defined(__ARM_NEON)); it is cfg(all(target_arch = "aarch64",
 * target_feature = "neon")) here, as in port/simd.h's twins.  The Neon
 * intrinsics are core::arch::aarch64's, one for one.
 *
 * The SVE functions are written with core::arch::asm!: the SVE intrinsics
 * of <arm_sve.h> exist in core::arch::aarch64 only behind the unstable
 * feature stdarch_aarch64_sve in the toolchain in use (rustc 1.100), and an
 * SVE register cannot be an operand of asm!.  So each SVE function is one
 * asm! block holding the whole body, with the C's loops as branches, one
 * instruction (or two, where the intrinsic yields a scalar) per intrinsic,
 * each under the C statement it implements.  The function carries the C's
 * pg_attribute_target("arch=armv8-a+sve") as #[target_feature(enable =
 * "sve")].  Which function runs is chosen at run time exactly as in the C.
 *
 *-------------------------------------------------------------------------
 */

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
use core::arch::aarch64::*;
#[cfg(all(
    target_arch = "aarch64",
    target_feature = "neon",
    USE_SVE_POPCNT_WITH_RUNTIME_CHECK
))]
use core::arch::asm;
#[cfg(not(all(target_arch = "aarch64", target_feature = "neon")))]
use core::ffi::c_int;
#[cfg(all(
    target_arch = "aarch64",
    target_feature = "neon",
    USE_SVE_POPCNT_WITH_RUNTIME_CHECK,
    any(HAVE_ELF_AUX_INFO, HAVE_GETAUXVAL)
))]
use core::ffi::c_ulong;
#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
use core::ffi::{c_char, c_int, c_uchar};

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
use pg_sys::*;

#[cfg(all(
    target_arch = "aarch64",
    target_feature = "neon",
    not(USE_SVE_POPCNT_WITH_RUNTIME_CHECK)
))]
pg_check_decl!(pg_popcount_optimized(_, _));
#[cfg(all(
    target_arch = "aarch64",
    target_feature = "neon",
    not(USE_SVE_POPCNT_WITH_RUNTIME_CHECK)
))]
pg_check_decl!(pg_popcount_masked_optimized(_, _, _));
/*
 * With USE_SVE_POPCNT_WITH_RUNTIME_CHECK the two are variables, function
 * pointers, as port/pg_bitutils.h declares them:
 *
 * extern PGDLLIMPORT uint64 (*pg_popcount_optimized) (const char *buf, int bytes);
 * extern PGDLLIMPORT uint64 (*pg_popcount_masked_optimized) (const char *buf, int bytes, uint8 mask);
 *
 * pg_check_decl! takes functions only.
 */
#[cfg(all(
    target_arch = "aarch64",
    target_feature = "neon",
    USE_SVE_POPCNT_WITH_RUNTIME_CHECK
))]
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const Option<unsafe extern "C" fn(*const c_char, c_int) -> uint64>; 2] = [
            &raw const pg_sys::pg_popcount_optimized,
            &raw const pg_popcount_optimized,
        ];
        let _: [*const Option<unsafe extern "C" fn(*const c_char, c_int, uint8) -> uint64>; 2] = [
            &raw const pg_sys::pg_popcount_masked_optimized,
            &raw const pg_popcount_masked_optimized,
        ];
    }
};

/* #ifdef USE_NEON */

/*
 * #include <arm_neon.h>
 *
 * #ifdef USE_SVE_POPCNT_WITH_RUNTIME_CHECK
 * #include <arm_sve.h>
 *
 * #if defined(HAVE_ELF_AUX_INFO) || defined(HAVE_GETAUXVAL)
 * #include <sys/auxv.h>
 * (Ancient glibc releases don't include the HWCAPxxx macros in sys/auxv.h;
 * there the C includes <asm/hwcap.h>, and so does src/pg_sys's
 * system_headers.h.)
 */

/*
 * The Neon versions are built regardless of whether we are building the SVE
 * versions.
 */

/* #ifdef USE_SVE_POPCNT_WITH_RUNTIME_CHECK */

/*
 * These are the SVE implementations of the popcount functions.
 */

/*
 * The function pointers are initially set to "choose" functions.  These
 * functions will first set the pointers to the right implementations (based on
 * what the current CPU supports) and then will call the pointer to fulfill the
 * caller's request.
 */
#[cfg(all(
    target_arch = "aarch64",
    target_feature = "neon",
    USE_SVE_POPCNT_WITH_RUNTIME_CHECK
))]
#[unsafe(no_mangle)]
pub static mut pg_popcount_optimized: Option<
    unsafe extern "C" fn(buf: *const c_char, bytes: c_int) -> uint64,
> = Some(pg_popcount_choose);
#[cfg(all(
    target_arch = "aarch64",
    target_feature = "neon",
    USE_SVE_POPCNT_WITH_RUNTIME_CHECK
))]
#[unsafe(no_mangle)]
pub static mut pg_popcount_masked_optimized: Option<
    unsafe extern "C" fn(buf: *const c_char, bytes: c_int, mask: uint8) -> uint64,
> = Some(pg_popcount_masked_choose);

#[cfg(all(
    target_arch = "aarch64",
    target_feature = "neon",
    USE_SVE_POPCNT_WITH_RUNTIME_CHECK
))]
#[inline]
unsafe fn pg_popcount_sve_available() -> bool {
    #[cfg(HAVE_ELF_AUX_INFO)]
    {
        let mut value: c_ulong = 0; /* uninitialized in the C */

        elf_aux_info(
            AT_HWCAP as c_int,
            (&raw mut value).cast(),
            size_of::<c_ulong>() as c_int,
        ) == 0
            && (value & HWCAP_SVE as c_ulong) != 0
    }
    #[cfg(all(not(HAVE_ELF_AUX_INFO), HAVE_GETAUXVAL))]
    {
        (getauxval(AT_HWCAP as c_ulong) & HWCAP_SVE as c_ulong) != 0
    }
    #[cfg(not(any(HAVE_ELF_AUX_INFO, HAVE_GETAUXVAL)))]
    {
        false
    }
}

#[cfg(all(
    target_arch = "aarch64",
    target_feature = "neon",
    USE_SVE_POPCNT_WITH_RUNTIME_CHECK
))]
#[inline]
unsafe fn choose_popcount_functions() {
    if pg_popcount_sve_available() {
        pg_popcount_optimized = Some(pg_popcount_sve);
        pg_popcount_masked_optimized = Some(pg_popcount_masked_sve);
    } else {
        pg_popcount_optimized = Some(pg_popcount_neon);
        pg_popcount_masked_optimized = Some(pg_popcount_masked_neon);
    }
}

#[cfg(all(
    target_arch = "aarch64",
    target_feature = "neon",
    USE_SVE_POPCNT_WITH_RUNTIME_CHECK
))]
unsafe extern "C" fn pg_popcount_choose(buf: *const c_char, bytes: c_int) -> uint64 {
    choose_popcount_functions();
    pg_popcount_optimized.unwrap_unchecked()(buf, bytes)
}

#[cfg(all(
    target_arch = "aarch64",
    target_feature = "neon",
    USE_SVE_POPCNT_WITH_RUNTIME_CHECK
))]
unsafe extern "C" fn pg_popcount_masked_choose(
    buf: *const c_char,
    bytes: c_int,
    mask: uint8,
) -> uint64 {
    choose_popcount_functions();
    pg_popcount_masked_optimized.unwrap_unchecked()(buf, bytes, mask)
}

/*
 * pg_popcount_sve
 *		Returns number of 1 bits in buf
 *
 * Registers: pred is p0; accum1 to accum4 are z0 to z3; vec is z4 (and d4
 * receives each svaddv_* sum, as the compiled C's uaddv does); the other
 * locals are the named operands.  bytes is an int, kept in a 32-bit
 * register, and vec_len and bytes_per_iteration are uint32: the C compares
 * bytes with bytes_per_iteration as unsigned (the usual arithmetic
 * conversions), compares it with 0 as signed, and subtracts in 32 bits.
 */
#[cfg(all(
    target_arch = "aarch64",
    target_feature = "neon",
    USE_SVE_POPCNT_WITH_RUNTIME_CHECK
))]
#[target_feature(enable = "sve")]
unsafe extern "C" fn pg_popcount_sve(buf: *const c_char, bytes: c_int) -> uint64 {
    /* uint32 vec_len, bytes_per_iteration: registers of the asm! block */
    let popcnt: uint64;

    asm!(
        /* svbool_t pred = svptrue_b64(); */
        "ptrue p0.d",
        /* svuint64_t accum1 = svdup_u64(0), accum2 = ..., accum3, accum4 */
        "mov z0.d, #0",
        "mov z1.d, #0",
        "mov z2.d, #0",
        "mov z3.d, #0",
        /* uint32 vec_len = svcntb(), (the conversion to uint32) */
        "cntb {vec_len:x}",
        "mov {vec_len:w}, {vec_len:w}",
        /* bytes_per_iteration = 4 * vec_len; */
        "lsl {bytes_per_iteration:w}, {vec_len:w}, #2",
        /* uint64 popcnt = 0; */
        "mov {popcnt}, #0",
        /*
         * For better instruction-level parallelism, each loop iteration operates
         * on a block of four registers.
         */
        /* for (; bytes >= bytes_per_iteration; bytes -= bytes_per_iteration) */
        "2:",
        "cmp {bytes:w}, {bytes_per_iteration:w}",
        "b.lo 3f",
        /* vec = svld1_u64(pred, (const uint64 *) buf); */
        "ld1d {{z4.d}}, p0/z, [{buf}]",
        /* accum1 = svadd_u64_x(pred, accum1, svcnt_u64_x(pred, vec)); */
        "cnt z4.d, p0/m, z4.d",
        "add z0.d, z0.d, z4.d",
        /* buf += vec_len; */
        "add {buf}, {buf}, {vec_len:x}",
        /* vec = svld1_u64(pred, (const uint64 *) buf); */
        "ld1d {{z4.d}}, p0/z, [{buf}]",
        /* accum2 = svadd_u64_x(pred, accum2, svcnt_u64_x(pred, vec)); */
        "cnt z4.d, p0/m, z4.d",
        "add z1.d, z1.d, z4.d",
        /* buf += vec_len; */
        "add {buf}, {buf}, {vec_len:x}",
        /* vec = svld1_u64(pred, (const uint64 *) buf); */
        "ld1d {{z4.d}}, p0/z, [{buf}]",
        /* accum3 = svadd_u64_x(pred, accum3, svcnt_u64_x(pred, vec)); */
        "cnt z4.d, p0/m, z4.d",
        "add z2.d, z2.d, z4.d",
        /* buf += vec_len; */
        "add {buf}, {buf}, {vec_len:x}",
        /* vec = svld1_u64(pred, (const uint64 *) buf); */
        "ld1d {{z4.d}}, p0/z, [{buf}]",
        /* accum4 = svadd_u64_x(pred, accum4, svcnt_u64_x(pred, vec)); */
        "cnt z4.d, p0/m, z4.d",
        "add z3.d, z3.d, z4.d",
        /* buf += vec_len; */
        "add {buf}, {buf}, {vec_len:x}",
        /* bytes -= bytes_per_iteration */
        "sub {bytes:w}, {bytes:w}, {bytes_per_iteration:w}",
        "b 2b",
        "3:",
        /*
         * If enough data remains, do another iteration on a block of two
         * registers.
         */
        /* bytes_per_iteration = 2 * vec_len; */
        "lsl {bytes_per_iteration:w}, {vec_len:w}, #1",
        /* if (bytes >= bytes_per_iteration) */
        "cmp {bytes:w}, {bytes_per_iteration:w}",
        "b.lo 4f",
        /* vec = svld1_u64(pred, (const uint64 *) buf); */
        "ld1d {{z4.d}}, p0/z, [{buf}]",
        /* accum1 = svadd_u64_x(pred, accum1, svcnt_u64_x(pred, vec)); */
        "cnt z4.d, p0/m, z4.d",
        "add z0.d, z0.d, z4.d",
        /* buf += vec_len; */
        "add {buf}, {buf}, {vec_len:x}",
        /* vec = svld1_u64(pred, (const uint64 *) buf); */
        "ld1d {{z4.d}}, p0/z, [{buf}]",
        /* accum2 = svadd_u64_x(pred, accum2, svcnt_u64_x(pred, vec)); */
        "cnt z4.d, p0/m, z4.d",
        "add z1.d, z1.d, z4.d",
        /* buf += vec_len; */
        "add {buf}, {buf}, {vec_len:x}",
        /* bytes -= bytes_per_iteration; */
        "sub {bytes:w}, {bytes:w}, {bytes_per_iteration:w}",
        "4:",
        /*
         * Add the accumulators.
         */
        /* popcnt += svaddv_u64(pred, svadd_u64_x(pred, accum1, accum2)); */
        "add z0.d, z0.d, z1.d",
        "uaddv d4, p0, z0.d",
        "fmov {sum}, d4",
        "add {popcnt}, {popcnt}, {sum}",
        /* popcnt += svaddv_u64(pred, svadd_u64_x(pred, accum3, accum4)); */
        "add z2.d, z2.d, z3.d",
        "uaddv d4, p0, z2.d",
        "fmov {sum}, d4",
        "add {popcnt}, {popcnt}, {sum}",
        /*
         * Process any remaining data.
         */
        /* for (; bytes > 0; bytes -= vec_len) */
        "5:",
        "cmp {bytes:w}, #0",
        "b.le 6f",
        /* pred = svwhilelt_b8_s32(0, bytes); */
        "whilelt p0.b, wzr, {bytes:w}",
        /* vec = svld1_u8(pred, (const uint8 *) buf); */
        "ld1b {{z4.b}}, p0/z, [{buf}]",
        /* popcnt += svaddv_u8(pred, svcnt_u8_x(pred, vec)); */
        "cnt z4.b, p0/m, z4.b",
        "uaddv d4, p0, z4.b",
        "fmov {sum}, d4",
        "add {popcnt}, {popcnt}, {sum}",
        /* buf += vec_len; */
        "add {buf}, {buf}, {vec_len:x}",
        /* bytes -= vec_len */
        "sub {bytes:w}, {bytes:w}, {vec_len:w}",
        "b 5b",
        "6:",
        buf = inout(reg) buf => _,
        bytes = inout(reg) bytes => _,
        vec_len = out(reg) _,
        bytes_per_iteration = out(reg) _,
        popcnt = out(reg) popcnt,
        sum = out(reg) _,
        out("v0") _,
        out("v1") _,
        out("v2") _,
        out("v3") _,
        out("v4") _,
        out("p0") _,
        options(readonly, nostack),
    );
    popcnt
}

/*
 * pg_popcount_masked_sve
 *		Returns number of 1 bits in buf after applying the mask to each byte
 *
 * Registers as in pg_popcount_sve; z5 holds the vector operand of each
 * svand_n_* (mask64, or mask, in every lane, as the compiled C's dup
 * makes it).
 */
#[cfg(all(
    target_arch = "aarch64",
    target_feature = "neon",
    USE_SVE_POPCNT_WITH_RUNTIME_CHECK
))]
#[target_feature(enable = "sve")]
unsafe extern "C" fn pg_popcount_masked_sve(
    buf: *const c_char,
    bytes: c_int,
    mask: uint8,
) -> uint64 {
    /* uint32 vec_len, bytes_per_iteration: registers of the asm! block */
    let popcnt: uint64;
    let mask64: uint64 = !0_u64 / 0xFF * mask as uint64;

    asm!(
        /* svbool_t pred = svptrue_b64(); */
        "ptrue p0.d",
        /* svuint64_t accum1 = svdup_u64(0), accum2 = ..., accum3, accum4 */
        "mov z0.d, #0",
        "mov z1.d, #0",
        "mov z2.d, #0",
        "mov z3.d, #0",
        /* uint32 vec_len = svcntb(), (the conversion to uint32) */
        "cntb {vec_len:x}",
        "mov {vec_len:w}, {vec_len:w}",
        /* bytes_per_iteration = 4 * vec_len; */
        "lsl {bytes_per_iteration:w}, {vec_len:w}, #2",
        /* uint64 popcnt = 0, mask64 = ~UINT64CONST(0) / 0xFF * mask; (mask64: an operand) */
        "mov {popcnt}, #0",
        /*
         * For better instruction-level parallelism, each loop iteration operates
         * on a block of four registers.
         */
        /* for (; bytes >= bytes_per_iteration; bytes -= bytes_per_iteration) */
        "2:",
        "cmp {bytes:w}, {bytes_per_iteration:w}",
        "b.lo 3f",
        /* vec = svand_n_u64_x(pred, svld1_u64(pred, (const uint64 *) buf), mask64); */
        "ld1d {{z4.d}}, p0/z, [{buf}]",
        "mov z5.d, {mask64}",
        "and z4.d, z4.d, z5.d",
        /* accum1 = svadd_u64_x(pred, accum1, svcnt_u64_x(pred, vec)); */
        "cnt z4.d, p0/m, z4.d",
        "add z0.d, z0.d, z4.d",
        /* buf += vec_len; */
        "add {buf}, {buf}, {vec_len:x}",
        /* vec = svand_n_u64_x(pred, svld1_u64(pred, (const uint64 *) buf), mask64); */
        "ld1d {{z4.d}}, p0/z, [{buf}]",
        "mov z5.d, {mask64}",
        "and z4.d, z4.d, z5.d",
        /* accum2 = svadd_u64_x(pred, accum2, svcnt_u64_x(pred, vec)); */
        "cnt z4.d, p0/m, z4.d",
        "add z1.d, z1.d, z4.d",
        /* buf += vec_len; */
        "add {buf}, {buf}, {vec_len:x}",
        /* vec = svand_n_u64_x(pred, svld1_u64(pred, (const uint64 *) buf), mask64); */
        "ld1d {{z4.d}}, p0/z, [{buf}]",
        "mov z5.d, {mask64}",
        "and z4.d, z4.d, z5.d",
        /* accum3 = svadd_u64_x(pred, accum3, svcnt_u64_x(pred, vec)); */
        "cnt z4.d, p0/m, z4.d",
        "add z2.d, z2.d, z4.d",
        /* buf += vec_len; */
        "add {buf}, {buf}, {vec_len:x}",
        /* vec = svand_n_u64_x(pred, svld1_u64(pred, (const uint64 *) buf), mask64); */
        "ld1d {{z4.d}}, p0/z, [{buf}]",
        "mov z5.d, {mask64}",
        "and z4.d, z4.d, z5.d",
        /* accum4 = svadd_u64_x(pred, accum4, svcnt_u64_x(pred, vec)); */
        "cnt z4.d, p0/m, z4.d",
        "add z3.d, z3.d, z4.d",
        /* buf += vec_len; */
        "add {buf}, {buf}, {vec_len:x}",
        /* bytes -= bytes_per_iteration */
        "sub {bytes:w}, {bytes:w}, {bytes_per_iteration:w}",
        "b 2b",
        "3:",
        /*
         * If enough data remains, do another iteration on a block of two
         * registers.
         */
        /* bytes_per_iteration = 2 * vec_len; */
        "lsl {bytes_per_iteration:w}, {vec_len:w}, #1",
        /* if (bytes >= bytes_per_iteration) */
        "cmp {bytes:w}, {bytes_per_iteration:w}",
        "b.lo 4f",
        /* vec = svand_n_u64_x(pred, svld1_u64(pred, (const uint64 *) buf), mask64); */
        "ld1d {{z4.d}}, p0/z, [{buf}]",
        "mov z5.d, {mask64}",
        "and z4.d, z4.d, z5.d",
        /* accum1 = svadd_u64_x(pred, accum1, svcnt_u64_x(pred, vec)); */
        "cnt z4.d, p0/m, z4.d",
        "add z0.d, z0.d, z4.d",
        /* buf += vec_len; */
        "add {buf}, {buf}, {vec_len:x}",
        /* vec = svand_n_u64_x(pred, svld1_u64(pred, (const uint64 *) buf), mask64); */
        "ld1d {{z4.d}}, p0/z, [{buf}]",
        "mov z5.d, {mask64}",
        "and z4.d, z4.d, z5.d",
        /* accum2 = svadd_u64_x(pred, accum2, svcnt_u64_x(pred, vec)); */
        "cnt z4.d, p0/m, z4.d",
        "add z1.d, z1.d, z4.d",
        /* buf += vec_len; */
        "add {buf}, {buf}, {vec_len:x}",
        /* bytes -= bytes_per_iteration; */
        "sub {bytes:w}, {bytes:w}, {bytes_per_iteration:w}",
        "4:",
        /*
         * Add the accumulators.
         */
        /* popcnt += svaddv_u64(pred, svadd_u64_x(pred, accum1, accum2)); */
        "add z0.d, z0.d, z1.d",
        "uaddv d4, p0, z0.d",
        "fmov {sum}, d4",
        "add {popcnt}, {popcnt}, {sum}",
        /* popcnt += svaddv_u64(pred, svadd_u64_x(pred, accum3, accum4)); */
        "add z2.d, z2.d, z3.d",
        "uaddv d4, p0, z2.d",
        "fmov {sum}, d4",
        "add {popcnt}, {popcnt}, {sum}",
        /*
         * Process any remaining data.
         */
        /* for (; bytes > 0; bytes -= vec_len) */
        "5:",
        "cmp {bytes:w}, #0",
        "b.le 6f",
        /* pred = svwhilelt_b8_s32(0, bytes); */
        "whilelt p0.b, wzr, {bytes:w}",
        /* vec = svand_n_u8_x(pred, svld1_u8(pred, (const uint8 *) buf), mask); */
        "ld1b {{z4.b}}, p0/z, [{buf}]",
        "mov z5.b, {mask:w}",
        "and z4.d, z4.d, z5.d",
        /* popcnt += svaddv_u8(pred, svcnt_u8_x(pred, vec)); */
        "cnt z4.b, p0/m, z4.b",
        "uaddv d4, p0, z4.b",
        "fmov {sum}, d4",
        "add {popcnt}, {popcnt}, {sum}",
        /* buf += vec_len; */
        "add {buf}, {buf}, {vec_len:x}",
        /* bytes -= vec_len */
        "sub {bytes:w}, {bytes:w}, {vec_len:w}",
        "b 5b",
        "6:",
        buf = inout(reg) buf => _,
        bytes = inout(reg) bytes => _,
        mask = in(reg) mask as uint32,
        mask64 = in(reg) mask64,
        vec_len = out(reg) _,
        bytes_per_iteration = out(reg) _,
        popcnt = out(reg) popcnt,
        sum = out(reg) _,
        out("v0") _,
        out("v1") _,
        out("v2") _,
        out("v3") _,
        out("v4") _,
        out("v5") _,
        out("p0") _,
        options(readonly, nostack),
    );
    popcnt
}

/* #else: ! USE_SVE_POPCNT_WITH_RUNTIME_CHECK */

/*
 * When the SVE version isn't available, there's no point in using function
 * pointers to vary the implementation.  We instead just make these actual
 * external functions when USE_SVE_POPCNT_WITH_RUNTIME_CHECK is not defined.
 * The compiler should be able to inline the Neon versions here.
 */
#[cfg(all(
    target_arch = "aarch64",
    target_feature = "neon",
    not(USE_SVE_POPCNT_WITH_RUNTIME_CHECK)
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_popcount_optimized(buf: *const c_char, bytes: c_int) -> uint64 {
    pg_popcount_neon(buf, bytes)
}

#[cfg(all(
    target_arch = "aarch64",
    target_feature = "neon",
    not(USE_SVE_POPCNT_WITH_RUNTIME_CHECK)
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_popcount_masked_optimized(
    buf: *const c_char,
    bytes: c_int,
    mask: uint8,
) -> uint64 {
    pg_popcount_masked_neon(buf, bytes, mask)
}

/* #endif: ! USE_SVE_POPCNT_WITH_RUNTIME_CHECK */

/*
 * pg_popcount64_neon
 *		Return number of 1 bits in word
 */
#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
#[inline]
unsafe fn pg_popcount64_neon(word: uint64) -> c_int {
    vaddv_u8(vcnt_u8(vld1_u8((&raw const word).cast::<uint8>()))) as c_int
}

/*
 * pg_popcount_neon
 *		Returns number of 1 bits in buf
 *
 * bytes is an int and bytes_per_iteration a uint32, so the C compares and
 * subtracts them as unsigned (the usual arithmetic conversions), and the
 * 8-byte loop compares and subtracts in size_t; the result is converted back
 * to int.  The 8-byte load is unaligned where buf is.
 */
#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
unsafe extern "C" fn pg_popcount_neon(mut buf: *const c_char, mut bytes: c_int) -> uint64 {
    let mut vec: uint8x16_t;
    let mut accum1: uint64x2_t = vdupq_n_u64(0);
    let mut accum2: uint64x2_t = vdupq_n_u64(0);
    let mut accum3: uint64x2_t = vdupq_n_u64(0);
    let mut accum4: uint64x2_t = vdupq_n_u64(0);
    let mut bytes_per_iteration: uint32 = (4 * size_of::<uint8x16_t>()) as uint32;
    let mut popcnt: uint64 = 0;

    /*
     * For better instruction-level parallelism, each loop iteration operates
     * on a block of four registers.
     */
    while bytes as uint32 >= bytes_per_iteration {
        vec = vld1q_u8(buf as *const uint8);
        accum1 = vpadalq_u32(accum1, vpaddlq_u16(vpaddlq_u8(vcntq_u8(vec))));
        buf = buf.add(size_of::<uint8x16_t>());

        vec = vld1q_u8(buf as *const uint8);
        accum2 = vpadalq_u32(accum2, vpaddlq_u16(vpaddlq_u8(vcntq_u8(vec))));
        buf = buf.add(size_of::<uint8x16_t>());

        vec = vld1q_u8(buf as *const uint8);
        accum3 = vpadalq_u32(accum3, vpaddlq_u16(vpaddlq_u8(vcntq_u8(vec))));
        buf = buf.add(size_of::<uint8x16_t>());

        vec = vld1q_u8(buf as *const uint8);
        accum4 = vpadalq_u32(accum4, vpaddlq_u16(vpaddlq_u8(vcntq_u8(vec))));
        buf = buf.add(size_of::<uint8x16_t>());

        bytes = (bytes as uint32).wrapping_sub(bytes_per_iteration) as c_int;
    }

    /*
     * If enough data remains, do another iteration on a block of two
     * registers.
     */
    bytes_per_iteration = (2 * size_of::<uint8x16_t>()) as uint32;
    if bytes as uint32 >= bytes_per_iteration {
        vec = vld1q_u8(buf as *const uint8);
        accum1 = vpadalq_u32(accum1, vpaddlq_u16(vpaddlq_u8(vcntq_u8(vec))));
        buf = buf.add(size_of::<uint8x16_t>());

        vec = vld1q_u8(buf as *const uint8);
        accum2 = vpadalq_u32(accum2, vpaddlq_u16(vpaddlq_u8(vcntq_u8(vec))));
        buf = buf.add(size_of::<uint8x16_t>());

        bytes = (bytes as uint32).wrapping_sub(bytes_per_iteration) as c_int;
    }

    /*
     * Add the accumulators.
     */
    popcnt += vaddvq_u64(vaddq_u64(accum1, accum2));
    popcnt += vaddvq_u64(vaddq_u64(accum3, accum4));

    /*
     * Process remaining 8-byte blocks.
     */
    while bytes as usize >= size_of::<uint64>() {
        popcnt += pg_popcount64_neon((buf as *const uint64).read_unaligned()) as uint64;
        buf = buf.add(size_of::<uint64>());
        bytes = (bytes as usize).wrapping_sub(size_of::<uint64>()) as c_int;
    }

    /*
     * Process any remaining data byte-by-byte.
     */
    /* while (bytes--): bytes is not read after the loop */
    while bytes != 0 {
        bytes -= 1;
        popcnt += pg_number_of_ones[*buf as c_uchar as usize] as uint64;
        buf = buf.add(1);
    }

    popcnt
}

/*
 * pg_popcount_masked_neon
 *		Returns number of 1 bits in buf after applying the mask to each byte
 *
 * The conversions are those of pg_popcount_neon.
 */
#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
unsafe extern "C" fn pg_popcount_masked_neon(
    mut buf: *const c_char,
    mut bytes: c_int,
    mask: uint8,
) -> uint64 {
    let mut vec: uint8x16_t;
    let maskv: uint8x16_t = vdupq_n_u8(mask);
    let mut accum1: uint64x2_t = vdupq_n_u64(0);
    let mut accum2: uint64x2_t = vdupq_n_u64(0);
    let mut accum3: uint64x2_t = vdupq_n_u64(0);
    let mut accum4: uint64x2_t = vdupq_n_u64(0);
    let mut bytes_per_iteration: uint32 = (4 * size_of::<uint8x16_t>()) as uint32;
    let mut popcnt: uint64 = 0;
    let mask64: uint64 = !0_u64 / 0xFF * mask as uint64;

    /*
     * For better instruction-level parallelism, each loop iteration operates
     * on a block of four registers.
     */
    while bytes as uint32 >= bytes_per_iteration {
        vec = vandq_u8(vld1q_u8(buf as *const uint8), maskv);
        accum1 = vpadalq_u32(accum1, vpaddlq_u16(vpaddlq_u8(vcntq_u8(vec))));
        buf = buf.add(size_of::<uint8x16_t>());

        vec = vandq_u8(vld1q_u8(buf as *const uint8), maskv);
        accum2 = vpadalq_u32(accum2, vpaddlq_u16(vpaddlq_u8(vcntq_u8(vec))));
        buf = buf.add(size_of::<uint8x16_t>());

        vec = vandq_u8(vld1q_u8(buf as *const uint8), maskv);
        accum3 = vpadalq_u32(accum3, vpaddlq_u16(vpaddlq_u8(vcntq_u8(vec))));
        buf = buf.add(size_of::<uint8x16_t>());

        vec = vandq_u8(vld1q_u8(buf as *const uint8), maskv);
        accum4 = vpadalq_u32(accum4, vpaddlq_u16(vpaddlq_u8(vcntq_u8(vec))));
        buf = buf.add(size_of::<uint8x16_t>());

        bytes = (bytes as uint32).wrapping_sub(bytes_per_iteration) as c_int;
    }

    /*
     * If enough data remains, do another iteration on a block of two
     * registers.
     */
    bytes_per_iteration = (2 * size_of::<uint8x16_t>()) as uint32;
    if bytes as uint32 >= bytes_per_iteration {
        vec = vandq_u8(vld1q_u8(buf as *const uint8), maskv);
        accum1 = vpadalq_u32(accum1, vpaddlq_u16(vpaddlq_u8(vcntq_u8(vec))));
        buf = buf.add(size_of::<uint8x16_t>());

        vec = vandq_u8(vld1q_u8(buf as *const uint8), maskv);
        accum2 = vpadalq_u32(accum2, vpaddlq_u16(vpaddlq_u8(vcntq_u8(vec))));
        buf = buf.add(size_of::<uint8x16_t>());

        bytes = (bytes as uint32).wrapping_sub(bytes_per_iteration) as c_int;
    }

    /*
     * Add the accumulators.
     */
    popcnt += vaddvq_u64(vaddq_u64(accum1, accum2));
    popcnt += vaddvq_u64(vaddq_u64(accum3, accum4));

    /*
     * Process remaining 8-byte blocks.
     */
    while bytes as usize >= size_of::<uint64>() {
        popcnt += pg_popcount64_neon((buf as *const uint64).read_unaligned() & mask64) as uint64;
        buf = buf.add(size_of::<uint64>());
        bytes = (bytes as usize).wrapping_sub(size_of::<uint64>()) as c_int;
    }

    /*
     * Process any remaining data byte-by-byte.
     */
    /* while (bytes--): bytes is not read after the loop */
    while bytes != 0 {
        bytes -= 1;
        popcnt += pg_number_of_ones[(*buf as c_uchar as c_int & mask as c_int) as usize] as uint64;
        buf = buf.add(1);
    }

    popcnt
}

/* #else: ! USE_NEON */

/* prevent linker complaints about empty module */
/* extern int	pg_popcount_aarch64_dummy_variable; (in the C file itself) */
#[cfg(not(all(target_arch = "aarch64", target_feature = "neon")))]
#[unsafe(no_mangle)]
pub static mut pg_popcount_aarch64_dummy_variable: c_int = 0;

/* #endif: ! USE_NEON */
