/*-------------------------------------------------------------------------
 *
 * pg_crc32c_armv8_choose.rs
 *	  Choose between ARMv8 and software CRC-32C implementation.
 *
 * On first call, checks if the CPU we're running on supports the ARMv8
 * CRC Extension. If it does, use the special instructions for CRC-32C
 * computation. Otherwise, fall back to the pure software implementation
 * (slicing-by-8).
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/port/pg_crc32c_armv8_choose.rs
 *
 * Ported from pg_crc32c_armv8_choose.c.  The C file stays in the tree for
 * the frontend programs that compile it (port/DECISIONS.md, 3); the server
 * links this port.
 *
 * __aarch64__ is cfg(target_arch = "aarch64"), and __NetBSD__
 * cfg(target_os = "netbsd").  The NetBSD arm and the HAVE_ELF_AUX_INFO
 * (FreeBSD, OpenBSD) arms have never been compiled: neither build here has
 * them, and the bindings have none of their names.
 *
 *-------------------------------------------------------------------------
 */

#[cfg(all(
    not(any(HAVE_ELF_AUX_INFO, target_os = "netbsd")),
    USE_PMULL_CRC32C_WITH_RUNTIME_CHECK,
    USE_ARMV8_CRC32C,
    target_os = "macos"
))]
use core::ffi::c_int;
#[cfg(any(HAVE_ELF_AUX_INFO, HAVE_GETAUXVAL))]
use core::ffi::c_ulong;
use core::ffi::c_void;
#[cfg(any(HAVE_ELF_AUX_INFO, target_os = "netbsd"))]
use core::ffi::{c_char, c_int};

use pg_sys::*;

/*
 * pg_comp_crc32c, against port/pg_crc32c.h's
 * "extern pg_crc32c (*pg_comp_crc32c) (pg_crc32c crc, const void *data, size_t len);"
 * (pg_check_decl! takes functions only)
 */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const Option<unsafe extern "C" fn(pg_crc32c, *const c_void, usize) -> pg_crc32c>;
            2] = [&raw const pg_sys::pg_comp_crc32c, &raw const pg_comp_crc32c];
    }
};

/* #ifndef FRONTEND: #include "postgres.h" */
// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

/*
 * #if defined(HAVE_ELF_AUX_INFO) || defined(HAVE_GETAUXVAL)
 * #include <sys/auxv.h>
 * (Ancient glibc releases don't include the HWCAPxxx macros in sys/auxv.h;
 * there the C includes <asm/hwcap.h>, and so does src/pg_sys's
 * system_headers.h.)
 *
 * #if defined(__NetBSD__): <sys/sysctl.h>, and on aarch64
 * <aarch64/armreg.h>
 */

#[allow(unreachable_code)]
unsafe fn pg_crc32c_armv8_available() -> bool {
    #[cfg(HAVE_ELF_AUX_INFO)]
    {
        let mut value: c_ulong = 0; /* uninitialized in the C */

        #[cfg(target_arch = "aarch64")]
        return elf_aux_info(
            AT_HWCAP as c_int,
            (&raw mut value).cast::<c_void>(),
            size_of::<c_ulong>() as c_int,
        ) == 0
            && (value & HWCAP_CRC32 as c_ulong) != 0;
        #[cfg(not(target_arch = "aarch64"))]
        return elf_aux_info(
            AT_HWCAP2 as c_int,
            (&raw mut value).cast::<c_void>(),
            size_of::<c_ulong>() as c_int,
        ) == 0
            && (value & HWCAP2_CRC32 as c_ulong) != 0;
    }
    #[cfg(all(not(HAVE_ELF_AUX_INFO), HAVE_GETAUXVAL))]
    {
        #[cfg(target_arch = "aarch64")]
        return (getauxval(AT_HWCAP as c_ulong) & HWCAP_CRC32 as c_ulong) != 0;
        #[cfg(not(target_arch = "aarch64"))]
        return (getauxval(AT_HWCAP2 as c_ulong) & HWCAP2_CRC32 as c_ulong) != 0;
    }
    #[cfg(all(not(HAVE_ELF_AUX_INFO), not(HAVE_GETAUXVAL), target_os = "netbsd"))]
    {
        /*
         * On NetBSD we can read the Instruction Set Attribute Registers via
         * sysctl.  For doubtless-historical reasons the sysctl interface is
         * completely different on 64-bit than 32-bit, but the underlying
         * registers contain the same fields.
         */
        const ISAR0_CRC32_BITPOS: c_int = 16;
        const ISAR0_CRC32_BITWIDTH: c_int = 4;
        /* #define WIDTHMASK(w)	((1 << (w)) - 1) */
        #[allow(non_snake_case)]
        fn WIDTHMASK(w: c_int) -> c_int {
            (1 << w) - 1
        }
        const SYSCTL_CPU_ID_MAXSIZE: usize = 64;

        let mut len: usize;
        let mut sysctlbuf: [uint64; SYSCTL_CPU_ID_MAXSIZE] = [0; SYSCTL_CPU_ID_MAXSIZE]; /* uninitialized in the C */
        /* We assume cpu0 is representative of all the machine's CPUs. */
        #[cfg(target_arch = "aarch64")]
        let path: *const c_char = c"machdep.cpu0.cpu_id".as_ptr();
        #[cfg(target_arch = "aarch64")]
        let expected_len: usize = size_of::<aarch64_sysctl_cpu_id>();
        #[cfg(not(target_arch = "aarch64"))]
        let path: *const c_char = c"machdep.id_isar".as_ptr();
        #[cfg(not(target_arch = "aarch64"))]
        let expected_len: usize = 6 * size_of::<c_int>();
        let fld: uint64;

        /* Fetch the appropriate set of register values. */
        len = size_of::<[uint64; SYSCTL_CPU_ID_MAXSIZE]>();
        pg_sys::libc::memset(sysctlbuf.as_mut_ptr().cast::<c_void>(), 0, len);
        if sysctlbyname(
            path,
            sysctlbuf.as_mut_ptr().cast::<c_void>(),
            &raw mut len,
            core::ptr::null(),
            0,
        ) != 0
        {
            return false; /* perhaps kernel is 64-bit and we aren't? */
        }
        if len != expected_len {
            return false; /* kernel API change? */
        }

        /* Fetch the CRC32 field from ISAR0. */
        /* #define ISAR0 ((struct aarch64_sysctl_cpu_id *) sysctlbuf)->ac_aa64isar0 */
        #[cfg(target_arch = "aarch64")]
        {
            fld = ((*(sysctlbuf.as_ptr() as *const aarch64_sysctl_cpu_id)).ac_aa64isar0
                >> ISAR0_CRC32_BITPOS)
                & WIDTHMASK(ISAR0_CRC32_BITWIDTH) as uint64;
        }
        /* #define ISAR0 ((int *) sysctlbuf)[5] */
        #[cfg(not(target_arch = "aarch64"))]
        {
            fld = ((*(sysctlbuf.as_ptr() as *const c_int).add(5) >> ISAR0_CRC32_BITPOS)
                & WIDTHMASK(ISAR0_CRC32_BITWIDTH)) as uint64;
        }

        /*
         * Current documentation defines only the field values 0 (No CRC32) and 1
         * (CRC32B/CRC32H/CRC32W/CRC32X/CRC32CB/CRC32CH/CRC32CW/CRC32CX).  Assume
         * that any future nonzero value will be a superset of 1.
         */
        return fld != 0;
    }
    #[cfg(all(not(HAVE_ELF_AUX_INFO), not(HAVE_GETAUXVAL), not(target_os = "netbsd")))]
    {
        false
    }
}

#[cfg(USE_PMULL_CRC32C_WITH_RUNTIME_CHECK)]
#[allow(unreachable_code)]
unsafe fn pg_pmull_available() -> bool {
    /* #if defined(__aarch64__) && defined(HWCAP_PMULL) */
    #[cfg(all(target_arch = "aarch64", HWCAP_PMULL))]
    {
        #[cfg(HAVE_ELF_AUX_INFO)]
        {
            let mut value: c_ulong = 0; /* uninitialized in the C */

            return elf_aux_info(
                AT_HWCAP as c_int,
                (&raw mut value).cast::<c_void>(),
                size_of::<c_ulong>() as c_int,
            ) == 0
                && (value & HWCAP_PMULL as c_ulong) != 0;
        }
        #[cfg(all(not(HAVE_ELF_AUX_INFO), HAVE_GETAUXVAL))]
        {
            return (getauxval(AT_HWCAP as c_ulong) & HWCAP_PMULL as c_ulong) != 0;
        }
        #[cfg(not(any(HAVE_ELF_AUX_INFO, HAVE_GETAUXVAL)))]
        {
            return false;
        }
    }
    #[cfg(not(all(target_arch = "aarch64", HWCAP_PMULL)))]
    {
        false
    }
}

/*
 * PERF: whether the CPU has the PMULL instructions, on macOS (see
 * pg_comp_crc32c_choose()).
 */
#[cfg(all(
    USE_PMULL_CRC32C_WITH_RUNTIME_CHECK,
    USE_ARMV8_CRC32C,
    target_os = "macos"
))]
unsafe fn pg_pmull_available_macos() -> bool {
    /* <sys/sysctl.h>, which the bindings do not cover on macOS */
    unsafe extern "C" {
        fn sysctlbyname(
            name: *const core::ffi::c_char,
            oldp: *mut c_void,
            oldlenp: *mut usize,
            newp: *mut c_void,
            newlen: usize,
        ) -> c_int;
    }
    let mut value: c_int = 0;
    let mut len: usize = size_of::<c_int>();

    sysctlbyname(
        c"hw.optional.arm.FEAT_PMULL".as_ptr(),
        (&raw mut value).cast::<c_void>(),
        &raw mut len,
        core::ptr::null_mut(),
        0,
    ) == 0
        && len == size_of::<c_int>()
        && value == 1
}

/*
 * This gets called on the first call. It replaces the function pointer
 * so that subsequent calls are routed directly to the chosen implementation.
 */
unsafe extern "C" fn pg_comp_crc32c_choose(
    crc: pg_crc32c,
    data: *const c_void,
    len: usize,
) -> pg_crc32c {
    /* set fallbacks */
    #[cfg(USE_ARMV8_CRC32C)]
    {
        /* On e.g. MacOS, our runtime feature detection doesn't work */
        pg_comp_crc32c = Some(pg_comp_crc32c_armv8);
    }
    #[cfg(not(USE_ARMV8_CRC32C))]
    {
        pg_comp_crc32c = Some(pg_comp_crc32c_sb8);
    }

    if pg_crc32c_armv8_available() {
        pg_comp_crc32c = Some(pg_comp_crc32c_armv8);

        #[cfg(USE_PMULL_CRC32C_WITH_RUNTIME_CHECK)]
        if pg_pmull_available() {
            pg_comp_crc32c = Some(pg_comp_crc32c_pmull);
        }
    }

    /*
     * PERF: 19.0 has no run-time detection on macOS, so it stays with
     * pg_comp_crc32c_armv8() there even where the CPU has the PMULL
     * instructions, which every Apple CPU has.  The kernel reports them as
     * hw.optional.arm.FEAT_PMULL; where it does, use the PMULL routine that
     * 19.0 uses on Linux and the BSDs for the same CPUs.  It computes the
     * same CRC-32C (inputs under 80 bytes go to pg_comp_crc32c_armv8()
     * itself); the CRC Extension it also needs is what USE_ARMV8_CRC32C
     * already assumes.
     */
    #[cfg(all(
        USE_PMULL_CRC32C_WITH_RUNTIME_CHECK,
        USE_ARMV8_CRC32C,
        target_os = "macos"
    ))]
    if pg_pmull_available_macos() {
        pg_comp_crc32c = Some(pg_comp_crc32c_pmull);
    }

    pg_comp_crc32c.unwrap_unchecked()(crc, data, len)
}

#[unsafe(no_mangle)]
pub static mut pg_comp_crc32c: Option<
    unsafe extern "C" fn(crc: pg_crc32c, data: *const c_void, len: usize) -> pg_crc32c,
> = Some(pg_comp_crc32c_choose);
