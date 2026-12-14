/*-------------------------------------------------------------------------
 *
 * checksum.rs
 *	  Checksum implementation for data pages.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/storage/page/checksum.rs
 *
 * Ported from checksum.c, with the parts of storage/checksum_impl.h and
 * storage/checksum_block_internal.h that checksum.c includes.  Other
 * programs (pg_checksums, pg_upgrade, ...) include checksum_impl.h
 * themselves and stay C.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_char;
use core::ffi::c_int;
/* the checksum_block_internal! macro is not expanded on arm64 */
#[cfg_attr(target_arch = "aarch64", allow(unused_imports))]
use core::ffi::c_void;
#[cfg_attr(target_arch = "aarch64", allow(unused_imports))]
use core::mem::size_of_val;
use core::mem::{ManuallyDrop, size_of};

#[cfg_attr(target_arch = "aarch64", allow(unused_imports))]
use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(pg_checksum_page(_, _));

/*
 * The actual code is in storage/checksum_impl.h.  This is done so that
 * external programs can incorporate the checksum code by #include'ing
 * that file from the exported Postgres headers.  (Compare our legacy
 * CRC code in pg_crc.h.)
 *
 * The PG_CHECKSUM_INTERNAL symbol allows core to use hardware-specific
 * coding without affecting external programs.
 */
/* #define PG_CHECKSUM_INTERNAL */
/* #include "storage/checksum_impl.h"	-- IWYU pragma: keep */

/*
 * What follows, down to pg_checksum_page(), is checksum_impl.h as
 * checksum.c includes it, with PG_CHECKSUM_INTERNAL defined.
 *
 *-------------------------------------------------------------------------
 *
 * checksum_impl.h
 *	  Checksum implementation for data pages.
 *
 * This file exists for the benefit of external programs that may wish to
 * check Postgres page checksums.  They can #include this to get the code
 * referenced by storage/checksum.h.  (Note: you may need to redefine
 * Assert() as empty to compile this successfully externally.)
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/include/storage/checksum_impl.h
 *
 *-------------------------------------------------------------------------
 */

/*
 * The algorithm used to checksum pages is chosen for very fast calculation.
 * Workloads where the database working set fits into OS file cache but not
 * into shared buffers can read in pages at a very fast pace and the checksum
 * algorithm itself can become the largest bottleneck.
 *
 * The checksum algorithm itself is based on the FNV-1a hash (FNV is shorthand
 * for Fowler/Noll/Vo).  The primitive of a plain FNV-1a hash folds in data 1
 * byte at a time according to the formula:
 *
 *	   hash = (hash ^ value) * FNV_PRIME
 *
 * FNV-1a algorithm is described at http://www.isthe.com/chongo/tech/comp/fnv/
 *
 * PostgreSQL doesn't use FNV-1a hash directly because it has bad mixing of
 * high bits - high order bits in input data only affect high order bits in
 * output data. To resolve this we xor in the value prior to multiplication
 * shifted right by 17 bits. The number 17 was chosen because it doesn't
 * have common denominator with set bit positions in FNV_PRIME and empirically
 * provides the fastest mixing for high order bits of final iterations quickly
 * avalanche into lower positions. For performance reasons we choose to combine
 * 4 bytes at a time. The actual hash formula used as the basis is:
 *
 *	   hash = (hash ^ value) * FNV_PRIME ^ ((hash ^ value) >> 17)
 *
 * The main bottleneck in this calculation is the multiplication latency. To
 * hide the latency and to make use of SIMD parallelism multiple hash values
 * are calculated in parallel. The page is treated as a 32 column two
 * dimensional array of 32 bit values. Each column is aggregated separately
 * into a partial checksum. Each partial checksum uses a different initial
 * value (offset basis in FNV terminology). The initial values actually used
 * were chosen randomly, as the values themselves don't matter as much as that
 * they are different and don't match anything in real data. After initializing
 * partial checksums each value in the column is aggregated according to the
 * above formula. Finally two more iterations of the formula are performed with
 * value 0 to mix the bits of the last value added.
 *
 * The partial checksums are then folded together using xor to form a single
 * 32-bit checksum. The caller can safely reduce the value to 16 bits
 * using modulo 2^16-1. That will cause a very slight bias towards lower
 * values but this is not significant for the performance of the
 * checksum.
 *
 * The algorithm choice was based on what instructions are available in SIMD
 * instruction sets. This meant that a fast and good algorithm needed to use
 * multiplication as the main mixing operator. The simplest multiplication
 * based checksum primitive is the one used by FNV. The prime used is chosen
 * for good dispersion of values. It has no known simple patterns that result
 * in collisions. Test of 5-bit differentials of the primitive over 64bit keys
 * reveals no differentials with 3 or more values out of 100000 random keys
 * colliding. Avalanche test shows that only high order bits of the last word
 * have a bias. Tests of 1-4 uncorrelated bit errors, stray 0 and 0xFF bytes,
 * overwriting page from random position to end with 0 bytes, and overwriting
 * random segments of page with 0x00, 0xFF and random data all show optimal
 * 2e-16 false positive rate within margin of error.
 *
 * Vectorization of the algorithm works best with a 32bit x 32bit -> 32bit
 * vector integer multiplication instruction, Examples include x86 AVX2
 * extensions (vpmulld) and ARM NEON (vmul.i32). Without that, vectorization
 * is still possible if the compiler can turn multiplication by FNV_PRIME
 * into a sequence of vectorized shifts and adds.  For simplicity we rely
 * on the compiler to do the vectorization for us. For GCC and clang the
 * flags -funroll-loops -ftree-vectorize are enough to achieve vectorization.
 *
 * The optimal amount of parallelism to use depends on CPU specific instruction
 * latency, SIMD instruction width, throughput and the amount of registers
 * available to hold intermediate state. Generally, more parallelism is better
 * up to the point that state doesn't fit in registers and extra load-store
 * instructions are needed to swap values in/out. The number chosen is a fixed
 * part of the algorithm because changing the parallelism changes the checksum
 * result.
 *
 * The parallelism number 32 was chosen based on the fact that it is the
 * largest state that fits into architecturally visible x86 SSE registers while
 * leaving some free registers for intermediate values. For processors
 * with 256-bit vector registers this leaves some performance on the table.
 *
 * When vectorization is not available it might be beneficial to restructure
 * the computation to calculate a subset of the columns at a time and perform
 * multiple passes to avoid register spilling. This optimization opportunity
 * is not used. Current coding also assumes that the compiler has the ability
 * to unroll the inner loop to avoid loop overhead and minimize register
 * spilling. For less sophisticated compilers it might be beneficial to
 * manually unroll the inner loop.
 */

/* number of checksums to calculate in parallel */
const N_SUMS: c_int = 32;
/* prime multiplier of FNV-1a hash */
const FNV_PRIME: c_int = 16777619;

/* Use a union so that this code is valid under strict aliasing */
#[repr(C)]
union PGChecksummablePage {
    /*
     * PageHeaderData is not Copy (its flexible array member), so a union
     * holds it in ManuallyDrop, which has the same layout; it is reached
     * through a cast of its address (phdr below).
     */
    phdr: ManuallyDrop<PageHeaderData>,
    data: [[uint32; N_SUMS as usize]; BLCKSZ as usize / (size_of::<uint32>() * N_SUMS as usize)],
}

/* sizeof and alignof of the C union, from a C program against the headers */
const _: () = assert!(size_of::<PGChecksummablePage>() == 8192);
const _: () = assert!(core::mem::align_of::<PGChecksummablePage>() == 8);

/* &cpage->phdr */
#[inline(always)]
unsafe fn phdr(cpage: *mut PGChecksummablePage) -> *mut PageHeaderData {
    (&raw mut (*cpage).phdr).cast::<PageHeaderData>()
}

/*
 * Base offsets to initialize each of the parallel FNV hashes into a
 * different initial state.
 */
static checksumBaseOffsets: [uint32; N_SUMS as usize] = [
    0x5B1F36E9, 0xB8525960, 0x02AB50AA, 0x1DE66D2A, 0x79FF467A, 0x9BB9F8A3, 0x217E7CD2, 0x83E13D2C,
    0xF8D4474F, 0xE39EB970, 0x42C6AE16, 0x993216FA, 0x7B093B5D, 0x98DAFF3C, 0xF718902A, 0x0B1C9CDB,
    0xE58F764B, 0x187636BC, 0x5D7B3BB1, 0xE73DE7DE, 0x92BEC979, 0xCCA6C0B2, 0x304A0979, 0x85AA43D4,
    0x783125BB, 0x6CA8EAA2, 0xE407EAC6, 0x4B5CFC3E, 0x9FBF8C76, 0x15CA20BE, 0xF2CA9FD3, 0x959BD756,
];

/*
 * Calculate one round of the checksum.
 *
 * #define CHECKSUM_COMP(checksum, value) \
 * do { \
 *	uint32 __tmp = (checksum) ^ (value); \
 *	(checksum) = __tmp * FNV_PRIME ^ (__tmp >> 17); \
 * } while (0)
 *
 * The macro assigns to its first argument, which the twin takes by pointer.
 * FNV_PRIME (an int) is converted to uint32 for the multiplication, which
 * wraps; `*` binds tighter than `^`.
 */
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
#[inline(always)]
unsafe fn CHECKSUM_COMP(checksum: *mut uint32, value: uint32) {
    let __tmp: uint32 = *checksum ^ value;
    *checksum = __tmp.wrapping_mul(FNV_PRIME as uint32) ^ (__tmp >> 17);
}

/*
 * Block checksum algorithm.  The page must be adequately aligned
 * (at least on 4-byte boundary).
 */
/* #ifdef PG_CHECKSUM_INTERNAL */
/* definitions in src/backend/storage/page/checksum.c */
/* static uint32 (*pg_checksum_block) (const PGChecksummablePage *page); */
/* (defined at the end of this file, where checksum.c gives it its value) */
/*
 * #else
 * -- static definition for external programs: not part of the backend --
 * #endif
 */

/*
 * Compute the checksum for a Postgres page.
 *
 * The page must be adequately aligned (at least on a 4-byte boundary).
 * Beware also that the checksum field of the page is transiently zeroed.
 *
 * The checksum includes the block number (to detect the case where a page is
 * somehow moved to a different location), the page header (excluding the
 * checksum itself), and the page data.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_checksum_page(page: *mut c_char, blkno: BlockNumber) -> uint16 {
    let cpage: *mut PGChecksummablePage = page as *mut PGChecksummablePage;
    let save_checksum: uint16;
    let mut checksum: uint32;

    /* We only calculate the checksum for properly-initialized pages */
    Assert!(!PageIsNew(page as Page));

    /*
     * Save pd_checksum and temporarily set it to zero, so that the checksum
     * calculation isn't affected by the old checksum stored on the page.
     * Restore it after, because actually updating the checksum is NOT part of
     * the API of this function.
     */
    save_checksum = (*phdr(cpage)).pd_checksum;
    (*phdr(cpage)).pd_checksum = 0;
    checksum = pg_checksum_block(cpage);
    (*phdr(cpage)).pd_checksum = save_checksum;

    /* Mix in the block number to detect transposed pages */
    checksum ^= blkno;

    /*
     * Reduce to a uint16 (to fit in the pd_checksum field) with an offset of
     * one. That avoids checksums of zero, which seems like a good idea.
     */
    /* 65535 (an int) is converted to uint32; the sum is at most 65535 */
    ((checksum % 65535) + 1) as uint16
}

/*
 * The end of checksum_impl.h; checksum.c resumes.
 */

/*
 * The body of storage/checksum_block_internal.h, which checksum.c includes
 * as the body of each block checksum function:
 *
 *-------------------------------------------------------------------------
 *
 * checksum_block_internal.h
 *	  Core algorithm for page checksums, semi-private to checksum_impl.h
 *	  and checksum.c.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/include/storage/checksum_block_internal.h
 *
 *-------------------------------------------------------------------------
 *
 * The C includes the file text in each function; the port expands this
 * macro there, so that each function (the AVX2 one with its target
 * feature) gets its own copy of the code, as in the C.
 */
#[cfg_attr(target_arch = "aarch64", allow(unused_macros))]
macro_rules! checksum_block_internal {
    ($page:ident) => {{
        /* there is deliberately not an #ifndef CHECKSUM_BLOCK_INTERNAL_H here */

        let mut sums: [uint32; N_SUMS as usize] = [0; N_SUMS as usize];
        let mut result: uint32 = 0;
        let mut i: uint32;
        let mut j: uint32;

        /* ensure that the size is compatible with the algorithm */
        Assert!(size_of::<PGChecksummablePage>() == BLCKSZ as usize);

        /* initialize partial checksums to their corresponding offsets */
        memcpy(
            sums.as_mut_ptr() as *mut c_void,
            checksumBaseOffsets.as_ptr() as *const c_void,
            size_of_val(&checksumBaseOffsets),
        );

        /* main checksum calculation */
        /*
         * i < BLCKSZ / (4 * N_SUMS) and j < N_SUMS bound the indexes of data
         * and sums by construction.
         */
        i = 0;
        while i < (BLCKSZ as usize / (size_of::<uint32>() * N_SUMS as usize)) as uint32 {
            j = 0;
            while j < N_SUMS as uint32 {
                CHECKSUM_COMP(
                    &raw mut sums[j as usize],
                    (*$page).data[i as usize][j as usize],
                );
                j += 1;
            }
            i += 1;
        }

        /* finally add in two rounds of zeroes for additional mixing */
        i = 0;
        while i < 2 {
            j = 0;
            while j < N_SUMS as uint32 {
                CHECKSUM_COMP(&raw mut sums[j as usize], 0);
                j += 1;
            }
            i += 1;
        }

        /* xor fold partial checksums together */
        i = 0;
        while i < N_SUMS as uint32 {
            result ^= sums[i as usize];
            i += 1;
        }

        return result;
    }};
}

unsafe extern "C" fn pg_checksum_block_fallback(page: *const PGChecksummablePage) -> uint32 {
    /*
     * PERF: on arm64 the same algorithm in NEON instructions, with a shorter
     * chain of dependent instructions (checksum_block_neon below); compiled
     * from the macro, the loop left two of the 32 lanes scalar and was 1.4
     * times slower than 19.0's.  Same result.
     */
    #[cfg(target_arch = "aarch64")]
    return checksum_block_neon(page);
    /* #include "storage/checksum_block_internal.h" */
    #[cfg(not(target_arch = "aarch64"))]
    checksum_block_internal!(page)
}

/*
 * PERF: checksum_block_internal.h for arm64, written with NEON intrinsics
 * (part of the base arm64 instruction set, so no run-time check).  The 32
 * lanes are eight vectors of four, lane j of vector g being sums[4 * g + j],
 * which is how the C compiler vectorises the C loop.
 *
 * The C runs, for each row i of the page and each lane j,
 *     tmp = sums[j] ^ data[i][j]; sums[j] = tmp * FNV_PRIME ^ (tmp >> 17)
 * so each lane is a serial chain in which every round costs the latency of
 * an XOR, a multiplication and another XOR.  Here the loop carries tmp
 * instead of sums[j]: the next round's tmp is
 *     sums[j] ^ data[i+1][j] = (tmp * FNV_PRIME) ^ (tmp >> 17) ^ data[i+1][j]
 * where the XOR with the data does not wait for the multiplication, and the
 * two XORs are one EOR3 where the CPU has the SHA3 extension (every Apple
 * CPU; two EORs elsewhere).  XOR is associative and commutative, so every
 * lane ends with the value the C computes.  After the last row come three
 * rounds with value 0: the completion of the last row's round, then the
 * C's two rounds of zeroes.  The final fold XORs the same 32 values as the
 * C, in another order.  Measured on an M-series core, one 8 kB page in
 * cache: 19.0's code 148 ns, the macro as first ported 212 ns, this 114 ns.
 */
#[cfg(target_arch = "aarch64")]
#[inline(always)]
unsafe fn checksum_block_neon(page: *const PGChecksummablePage) -> uint32 {
    use core::arch::aarch64::*;

    /* one round: tmp' = tmp * FNV_PRIME ^ (tmp >> 17) ^ value */
    #[inline(always)]
    unsafe fn round(x: uint32x4_t, prime: uint32x4_t, value: uint32x4_t) -> uint32x4_t {
        #[cfg(target_feature = "sha3")]
        {
            veor3q_u32(vmulq_u32(x, prime), vshrq_n_u32::<17>(x), value)
        }
        #[cfg(not(target_feature = "sha3"))]
        {
            veorq_u32(vmulq_u32(x, prime), veorq_u32(vshrq_n_u32::<17>(x), value))
        }
    }

    const ROWS: usize = BLCKSZ as usize / (size_of::<uint32>() * N_SUMS as usize);
    const GROUPS: usize = N_SUMS as usize / 4;
    let base: *const uint32 = checksumBaseOffsets.as_ptr();
    let data: *const uint32 = (&raw const (*page).data).cast::<uint32>();
    let prime: uint32x4_t = vdupq_n_u32(FNV_PRIME as uint32);
    let zero: uint32x4_t = vdupq_n_u32(0);
    let mut t: [uint32x4_t; GROUPS] = [zero; GROUPS];

    /* sums initialized to checksumBaseOffsets, then the first row's XOR */
    for (g, tg) in t.iter_mut().enumerate() {
        *tg = veorq_u32(vld1q_u32(base.add(g * 4)), vld1q_u32(data.add(g * 4)));
    }
    /* rows 1 to 63: finish the previous row's round, XOR in this row */
    let mut row: usize = 1;
    while row < ROWS {
        for (g, tg) in t.iter_mut().enumerate() {
            *tg = round(
                *tg,
                prime,
                vld1q_u32(data.add(row * N_SUMS as usize + g * 4)),
            );
        }
        row += 1;
    }
    /* finish the last row's round, then the two rounds of zeroes */
    for _ in 0..3 {
        for tg in t.iter_mut() {
            *tg = round(*tg, prime, zero);
        }
    }

    /* xor fold partial checksums together */
    let x: uint32x4_t = veorq_u32(
        veorq_u32(veorq_u32(t[0], t[1]), veorq_u32(t[2], t[3])),
        veorq_u32(veorq_u32(t[4], t[5]), veorq_u32(t[6], t[7])),
    );
    vgetq_lane_u32::<0>(x)
        ^ vgetq_lane_u32::<1>(x)
        ^ vgetq_lane_u32::<2>(x)
        ^ vgetq_lane_u32::<3>(x)
}

/*
 * AVX2-optimized block checksum algorithm.
 */
/*
 * Never compiled on the machines this port is built on (arm64), where
 * pg_config.h does not define USE_AVX2_WITH_RUNTIME_CHECK.
 */
#[cfg(USE_AVX2_WITH_RUNTIME_CHECK)]
/* pg_attribute_target("avx2") */
#[target_feature(enable = "avx2")]
unsafe extern "C" fn pg_checksum_block_avx2(page: *const PGChecksummablePage) -> uint32 {
    /* #include "storage/checksum_block_internal.h" */
    checksum_block_internal!(page)
}
/* #endif -- USE_AVX2_WITH_RUNTIME_CHECK */

/*
 * Choose the best available checksum implementation.
 */
unsafe extern "C" fn pg_checksum_choose(page: *const PGChecksummablePage) -> uint32 {
    pg_checksum_block = pg_checksum_block_fallback;

    /*
     * Compiled only where pg_config.h defines USE_AVX2_WITH_RUNTIME_CHECK
     * (x86-64); x86_feature_available() is the twin in port/pg_cpu.rs.
     */
    #[cfg(USE_AVX2_WITH_RUNTIME_CHECK)]
    if x86_feature_available(PG_AVX2) {
        pg_checksum_block = pg_checksum_block_avx2;
    }

    pg_checksum_block(page)
}

static mut pg_checksum_block: unsafe extern "C" fn(page: *const PGChecksummablePage) -> uint32 =
    pg_checksum_choose;
