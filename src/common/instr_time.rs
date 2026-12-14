/*-------------------------------------------------------------------------
 *
 * instr_time.rs
 *	   Non-inline parts of the portable high-precision interval timing
 *	 implementation
 *
 * Portions Copyright (c) 2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/common/instr_time.rs
 *
 * Ported from instr_time.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 * Port notes.
 *
 * `#if PG_INSTR_TSC_CLOCK` is `#[cfg(target_arch = "x86_64")]`:
 * portability/instr_time.h sets it to 1 exactly for `defined(__x86_64__)
 * || defined(_M_X64)`, a choice of the compiler's target, as the twins in
 * pg_sys/include/portability/instr_time.rs make it.  Neither build here is
 * x86-64, so the TSC code (tsc_info, pg_initialize_timing_tsc,
 * set_ticks_per_ns_for_tsc, tsc_detect_frequency, tsc_use_by_default,
 * pg_tsc_calibrate_frequency, pg_timing_tsc_clock_source_info) has never
 * been compiled: on arm64 bindgen binds neither TscClockSourceInfo nor
 * port/pg_cpu.h, whose declarations exist only for x86.  An x86-64 build
 * compiles it for the first time (port/DECISIONS.md, 13).
 *
 * `#ifndef WIN32` / `#else` is `#[cfg(not(windows))]` / `#[cfg(windows)]`.
 * pg_sys has no declarations of the Windows API, so a Windows build fails
 * to compile in the #[cfg(windows)] code until they are added.
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

#[allow(unused_imports)]
use core::ffi::{c_char, c_int};

use pg_sys::*;

pg_check_decl!(pg_initialize_timing());
pg_check_decl!(pg_set_timing_clock_source(_));
#[cfg(target_arch = "x86_64")]
pg_check_decl!(pg_initialize_timing_tsc());
#[cfg(target_arch = "x86_64")]
pg_check_decl!(pg_timing_tsc_clock_source_info());

/*
 * Stores what the number of ticks needs to be multiplied with to end up
 * with nanoseconds using integer math.
 *
 * In certain cases (TSC on x86-64, and QueryPerformanceCounter on Windows)
 * the ticks to nanoseconds conversion requires floating point math because:
 *
 * sec = ticks / frequency_hz
 * ns  = ticks / frequency_hz * 1,000,000,000
 * ns  = ticks * (1,000,000,000 / frequency_hz)
 * ns  = ticks * (1,000,000 / frequency_khz) <-- now in kilohertz
 *
 * Here, 'ns' is usually a floating point number. For example for a 2.5 GHz CPU
 * the scaling factor becomes 1,000,000 / 2,500,000 = 0.4.
 *
 * To be able to use integer math we work around the lack of precision. We
 * first scale the integer up (left shift by TICKS_TO_NS_SHIFT) and after the
 * multiplication by the number of ticks in pg_ticks_to_ns() we shift right by
 * the same amount.
 *
 * We remember the maximum number of ticks that can be multiplied by the scale
 * factor without overflowing so we can check via a * b > max <=> a > max / b.
 *
 * However, as this is meant for interval measurements, it is unlikely that the
 * overflow path is actually taken in typical scenarios, since overflows would
 * only occur for intervals longer than 6.5 days.
 *
 * Note we utilize unsigned integers even though ticks are stored as a signed
 * value to encourage compilers to generate better assembly, since we can be
 * sure these values are not negative.
 *
 * In all other cases we are using clock_gettime(), which uses nanoseconds
 * as ticks. Hence, we set the multiplier to zero, which causes pg_ticks_to_ns
 * to return the original value.
 */
#[unsafe(no_mangle)]
pub static mut ticks_per_ns_scaled: uint64 = 0;
#[unsafe(no_mangle)]
pub static mut max_ticks_no_overflow: uint64 = 0;
#[unsafe(no_mangle)]
pub static mut timing_initialized: bool = false;
/* the enumerator is converted to the int */
#[unsafe(no_mangle)]
pub static mut timing_clock_source: c_int = TIMING_CLOCK_SOURCE_AUTO as c_int;

#[unsafe(no_mangle)]
pub static mut timing_tsc_enabled: bool = false;
#[unsafe(no_mangle)]
pub static mut timing_tsc_frequency_khz: int32 = -1;

/* each definition has the type portability/instr_time.h declares */
const _: () = {
    #[allow(dead_code)]
    unsafe fn check() {
        let _: [*mut uint64; 2] = [
            &raw mut pg_sys::ticks_per_ns_scaled,
            &raw mut ticks_per_ns_scaled,
        ];
        let _: [*mut uint64; 2] = [
            &raw mut pg_sys::max_ticks_no_overflow,
            &raw mut max_ticks_no_overflow,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::timing_initialized,
            &raw mut timing_initialized,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::timing_clock_source,
            &raw mut timing_clock_source,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::timing_tsc_enabled,
            &raw mut timing_tsc_enabled,
        ];
        let _: [*mut int32; 2] = [
            &raw mut pg_sys::timing_tsc_frequency_khz,
            &raw mut timing_tsc_frequency_khz,
        ];
    }
};

/* #if PG_INSTR_TSC_CLOCK */
/* {.calibrated_frequency_khz = -1}: the other members are zero */
#[cfg(target_arch = "x86_64")]
static mut tsc_info: TscClockSourceInfo = TscClockSourceInfo {
    frequency_khz: 0,
    calibrated_frequency_khz: -1,
    frequency_source: [0; 128],
};
/* #endif */

/*
 * Initializes timing infrastructure. Must be called before making any use
 * of INSTR* macros.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_initialize_timing() {
    if timing_initialized {
        return;
    }

    set_ticks_per_ns_system();
    timing_initialized = true;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_set_timing_clock_source(source: TimingClockSourceType) -> bool {
    Assert!(timing_initialized);

    /* #if PG_INSTR_TSC_CLOCK */
    #[cfg(target_arch = "x86_64")]
    {
        pg_initialize_timing_tsc();

        match source {
            TIMING_CLOCK_SOURCE_AUTO => {
                timing_tsc_enabled = (timing_tsc_frequency_khz > 0) && tsc_use_by_default();
            }
            TIMING_CLOCK_SOURCE_SYSTEM => {
                timing_tsc_enabled = false;
            }
            TIMING_CLOCK_SOURCE_TSC => {
                /* Tell caller TSC is not usable */
                if timing_tsc_frequency_khz <= 0 {
                    return false;
                }
                timing_tsc_enabled = true;
            }
            /* a value that is no enumerator matches no case */
            _ => {}
        }
    }
    /* #endif */

    set_ticks_per_ns();
    /* the enum is converted to the int */
    timing_clock_source = source as c_int;
    true
}

unsafe fn set_ticks_per_ns() {
    /* #if PG_INSTR_TSC_CLOCK */
    #[cfg(target_arch = "x86_64")]
    if timing_tsc_enabled {
        set_ticks_per_ns_for_tsc();
        return;
    }
    /* #endif */
    set_ticks_per_ns_system();
}

/* #ifndef WIN32 */

#[cfg(not(windows))]
unsafe fn set_ticks_per_ns_system() {
    ticks_per_ns_scaled = 0;
    max_ticks_no_overflow = 0;
}

/* #else							/* WIN32 */ */

/* GetTimerFrequency returns counts per second */
#[cfg(windows)]
#[inline(always)]
unsafe fn GetTimerFrequency() -> f64 {
    let mut f = core::mem::MaybeUninit::<LARGE_INTEGER>::uninit();

    QueryPerformanceFrequency(f.as_mut_ptr());
    (*f.as_ptr()).QuadPart as f64
}

/*
 * The int64 shifted constant is converted to double for the division, and
 * the quotient to the uint64; PG_INT64_MAX is converted to uint64 for the
 * second division.
 */
#[cfg(windows)]
unsafe fn set_ticks_per_ns_system() {
    ticks_per_ns_scaled = ((NS_PER_S << TICKS_TO_NS_SHIFT) as f64 / GetTimerFrequency()) as uint64;
    max_ticks_no_overflow = PG_INT64_MAX as uint64 / ticks_per_ns_scaled;
}

/* #endif							/* WIN32 */ */

/* TSC specific logic */

/* #if PG_INSTR_TSC_CLOCK */

/*
 * Initialize the TSC clock source by determining its usability and frequency.
 *
 * This can be called multiple times without causing repeated work, as
 * timing_tsc_frequency_khz will be set to 0 if a prior call determined the
 * TSC is not usable. On EXEC_BACKEND (Windows), the TSC frequency may also be
 * set by restore_backend_variables.
 */
#[cfg(target_arch = "x86_64")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_initialize_timing_tsc() {
    if timing_tsc_frequency_khz < 0 {
        tsc_detect_frequency();
    }
}

/*
 * The int64 quotient is converted to the uint64 on assignment;
 * PG_INT64_MAX is converted to uint64 for the second division.
 */
#[cfg(target_arch = "x86_64")]
unsafe fn set_ticks_per_ns_for_tsc() {
    ticks_per_ns_scaled =
        (((NS_PER_S / 1000) << TICKS_TO_NS_SHIFT) / timing_tsc_frequency_khz as int64) as uint64;
    max_ticks_no_overflow = PG_INT64_MAX as uint64 / ticks_per_ns_scaled;
}

/*
 * Detect the TSC frequency and whether RDTSCP is available on x86-64.
 *
 * This can't be reliably determined at compile time, since the
 * availability of an "invariant" TSC (that is not affected by CPU
 * frequency changes) is dependent on the CPU architecture. Additionally,
 * there are cases where TSC availability is impacted by virtualization,
 * where a simple cpuid feature check would not be enough.
 */
/*
 * tsc_info.frequency_source is reached through a raw pointer, its size is
 * the array's (128).  x86_tsc_frequency_khz() returns a uint32, converted to
 * the int32 on assignment; so is pg_tsc_calibrate_frequency()'s.
 */
#[cfg(target_arch = "x86_64")]
unsafe fn tsc_detect_frequency() {
    let frequency_source: *mut c_char = (&raw mut tsc_info.frequency_source).cast::<c_char>();
    let frequency_source_size: usize = core::mem::size_of::<[c_char; 128]>();

    timing_tsc_frequency_khz = 0;
    tsc_info.frequency_khz = 0;
    *frequency_source.add(0) = b'\0' as c_char;

    strlcat(
        frequency_source,
        c"x86".as_ptr(),
        frequency_source_size as _,
    );

    /* We require RDTSCP support and an invariant TSC, bail if not available */
    if !x86_feature_available(PG_RDTSCP) {
        strlcat(
            frequency_source,
            c", no rdtscp".as_ptr(),
            frequency_source_size as _,
        );
        return;
    }

    if !x86_feature_available(PG_TSC_INVARIANT) {
        strlcat(
            frequency_source,
            c", not invariant".as_ptr(),
            frequency_source_size as _,
        );
        return;
    }

    /* Determine speed at which the TSC advances */
    timing_tsc_frequency_khz =
        x86_tsc_frequency_khz(frequency_source, frequency_source_size as _) as int32;
    if timing_tsc_frequency_khz > 0 {
        tsc_info.frequency_khz = timing_tsc_frequency_khz;
        return;
    }

    /*
     * CPUID did not give us the TSC frequency. We can instead measure the
     * frequency by comparing ticks against walltime in a calibration loop.
     */
    if tsc_info.calibrated_frequency_khz < 0 {
        tsc_info.calibrated_frequency_khz = pg_tsc_calibrate_frequency() as int32;
    }

    timing_tsc_frequency_khz = tsc_info.calibrated_frequency_khz;
    if timing_tsc_frequency_khz > 0 {
        strlcat(
            frequency_source,
            c", calibration".as_ptr(),
            frequency_source_size as _,
        );
        tsc_info.frequency_khz = timing_tsc_frequency_khz;
    }
}

/*
 * Decides whether to use the TSC clock source if the user did not specify it
 * one way or the other, and it is available (checked separately).
 *
 * Inspired by the Linux kernel's clocksource watchdog disable logic as updated
 * in 2021 to reflect the reliability of the TSC on Intel platforms, see
 * check_system_tsc_reliable() in arch/x86/kernel/tsc.c, as well as discussion
 * in https://lore.kernel.org/lkml/87eekfk8bd.fsf@nanos.tec.linutronix.de/
 * and https://lore.kernel.org/lkml/87a6pimt1f.ffs@nanos.tec.linutronix.de/
 * for reference.
 *
 * When tsc_detect_frequency determines the TSC is viable (invariant, etc.), and
 * we're on an Intel platform (determined via TSC_ADJUST), we consider the TSC
 * trustworthy by default, matching the Linux kernel.
 *
 * On other CPU platforms (e.g. AMD), or in some virtual machines, we don't have
 * an easy way to determine the TSC's reliability. If on Linux, we can check if
 * TSC is the active clocksource, based on it having run the watchdog logic to
 * monitor TSC correctness. For other platforms the user must explicitly enable
 * it via GUC instead.
 */
#[cfg(target_arch = "x86_64")]
unsafe fn tsc_use_by_default() -> bool {
    if x86_feature_available(PG_TSC_ADJUST) {
        return true;
    }

    /* #if defined(__linux__) */
    #[cfg(target_os = "linux")]
    {
        let fp: *mut FILE;
        let mut buf: [c_char; 128] = [0; 128];

        fp = fopen(
            c"/sys/devices/system/clocksource/clocksource0/current_clocksource".as_ptr(),
            c"r".as_ptr(),
        );
        if !fp.is_null() {
            let is_tsc: bool = !fgets(buf.as_mut_ptr(), 128 as c_int, fp).is_null()
                && pg_sys::libc::strcmp(buf.as_ptr(), c"tsc\n".as_ptr()) == 0;

            fclose(fp);
            if is_tsc {
                return true;
            }
        }
    }
    /* #endif */

    false
}

/*
 * Calibrate the TSC frequency by comparing TSC ticks against walltime.
 *
 * Takes initial TSC and system clock snapshots, then loops, recomputing the
 * frequency each TSC_CALIBRATION_SKIPS iterations from cumulative TSC
 * ticks divided by elapsed time.
 *
 * Once the frequency estimate stabilizes (consecutive iterations agree), we
 * consider it converged and the frequency in KHz is returned. If either too
 * many iterations or a time limit passes without convergence, 0 is returned.
 */
/* `#define TSC_CALIBRATION_MAX_NS (50 * NS_PER_MS)`: an int64 */
#[cfg(target_arch = "x86_64")]
const TSC_CALIBRATION_MAX_NS: int64 = 50 * NS_PER_MS;
#[cfg(target_arch = "x86_64")]
const TSC_CALIBRATION_ITERATIONS: c_int = 1000000;
#[cfg(target_arch = "x86_64")]
const TSC_CALIBRATION_SKIPS: c_int = 100;
#[cfg(target_arch = "x86_64")]
const TSC_CALIBRATION_STABLE_CYCLES: c_int = 10;
/*
 * The int64s are converted to double for the division, the int 1000s (and
 * the 1 of the stability test) for the products, which is why they are
 * written 1000.0 and 1.0; `(uint32) freq_khz` is the compiled C's conversion
 * (double_to_uint32_as_c).
 */
#[cfg(target_arch = "x86_64")]
unsafe fn pg_tsc_calibrate_frequency() -> uint32 {
    /* set by INSTR_TIME_SET_CURRENT below; uninitialized in the C */
    let mut initial_wall: instr_time = instr_time { ticks: 0 };
    let initial_tsc: int64;
    let mut freq_khz: f64 = 0.0;
    let mut prev_freq_khz: f64 = 0.0;
    let mut stable_count: c_int = 0;
    let mut prev_tsc: int64;
    let saved_clock_source: c_int = timing_clock_source;

    /*
     * Frequency must be initialized to avoid recursion via
     * pg_set_timing_clock_source.
     */
    Assert!(timing_tsc_frequency_khz >= 0);

    /* Ensure INSTR_* calls below work on system time */
    pg_set_timing_clock_source(TIMING_CLOCK_SOURCE_SYSTEM);

    INSTR_TIME_SET_CURRENT(&raw mut initial_wall);

    initial_tsc = pg_rdtscp();
    prev_tsc = initial_tsc;

    let mut i: c_int = 0;
    while i < TSC_CALIBRATION_ITERATIONS {
        /* set by INSTR_TIME_SET_CURRENT below; uninitialized in the C */
        let mut now_wall: instr_time = instr_time { ticks: 0 };
        let now_tsc: int64;
        let elapsed_ns: int64;
        let elapsed_ticks: int64;

        INSTR_TIME_SET_CURRENT(&raw mut now_wall);

        now_tsc = pg_rdtscp();

        INSTR_TIME_SUBTRACT(&raw mut now_wall, initial_wall);
        elapsed_ns = INSTR_TIME_GET_NANOSEC(now_wall);

        /* Safety: bail out if we've taken too long */
        if elapsed_ns >= TSC_CALIBRATION_MAX_NS {
            break;
        }

        elapsed_ticks = now_tsc.wrapping_sub(initial_tsc);

        /*
         * Skip if TSC hasn't advanced, or we walked backwards for some
         * reason.
         */
        if now_tsc == prev_tsc || elapsed_ns <= 0 || elapsed_ticks <= 0 {
            i += 1;
            continue;
        }

        /*
         * We only measure frequency every TSC_CALIBRATION_SKIPS to avoid
         * stabilizing based on just a handful of RDTSC instructions.
         */
        if i % TSC_CALIBRATION_SKIPS != 0 {
            i += 1;
            continue;
        }

        freq_khz = ((elapsed_ticks as f64 / elapsed_ns as f64) * 1000.0) * 1000.0;

        /*
         * Once freq_khz / prev_freq_khz is small, check if it stays that way.
         * If it does for long enough, we've got a winner frequency.
         */
        if prev_freq_khz != 0.0 && pg_sys::libc::fabs(1.0 - freq_khz / prev_freq_khz) < 0.0001 {
            stable_count += 1;
            if stable_count >= TSC_CALIBRATION_STABLE_CYCLES {
                break;
            }
        } else {
            stable_count = 0;
        }

        prev_tsc = now_tsc;
        prev_freq_khz = freq_khz;
        i += 1;
    }

    /* Restore the previous clock source */
    /* the int is converted to the enum's unsigned type */
    pg_set_timing_clock_source(saved_clock_source as TimingClockSourceType);

    if stable_count < TSC_CALIBRATION_STABLE_CYCLES {
        return 0; /* did not converge */
    }

    pg_sys::cconv::double_to_uint32_as_c(freq_khz)
}

/*
 * Returns TSC clock source information for diagnostic purposes.
 *
 * On first call, may run the TSC calibration loop (if not already done during
 * frequency detection) which can take up to TSC_CALIBRATION_MAX_NS.
 * Subsequent calls return cached results.
 *
 * Note: This won't return the right info in EXEC_BACKEND builds if this were
 * used in the backend (which it currently is not), as tsc_info is not copied
 * using read_backend_variables - only the TSC frequency is.
 */
#[cfg(target_arch = "x86_64")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_timing_tsc_clock_source_info() -> *const TscClockSourceInfo {
    if tsc_info.frequency_khz > 0 && tsc_info.calibrated_frequency_khz < 0 {
        tsc_info.calibrated_frequency_khz = pg_tsc_calibrate_frequency() as int32;
    }

    &raw const tsc_info
}

/* #endif							/* PG_INSTR_TSC_CLOCK */ */
