//! PERF: the byte scans of COPY TO and COPY FROM (copyto.rs,
//! copyfromparse.rs), in a file of their own so that port/perf/x86-check can
//! compile them unchanged into a host-side test (it compares them with
//! byte-by-byte references on x86-64 and arm64).  They use nothing but
//! `core` and the Vector8 twins of port/simd.h.

#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
use pg_sys::{
    Vector8, vector8_broadcast, vector8_eq, vector8_highbit_mask, vector8_is_highbit_set,
    vector8_load, vector8_min, vector8_or,
};

/*
 * PERF: helpers for scanning COPY data many bytes at a time.  19.0's
 * copyto.c and copyfromparse.c look at one byte at a time for the few
 * characters that need attention (control characters, the delimiter, a
 * backslash, the quote).  copy_scan_special() finds the first byte of
 * [p, end) that is in a given set, reading only bytes inside that range,
 * and returns end when there is none.  Its callers then do exactly what the
 * C's loop does at that byte; the bytes skipped are the ones the C's loop
 * steps over without doing anything.  The result is the same pointer a
 * byte-by-byte search gives, on every platform: 16 bytes at a time with
 * SSE2 or NEON (each lane compared exactly), 8 bytes at a time otherwise
 * (word arithmetic whose lowest flagged byte is always a true match: a
 * borrow only moves upward from a matching byte), then byte by byte.
 */

/* The set of bytes copy_scan_special() looks for: every byte below lt (when
 * the LT parameter is true; lt is then 1 to 0x80), and the bytes in c. */
#[derive(Clone, Copy)]
pub(crate) struct CopyScanSet {
    pub(crate) lt: u8,
    pub(crate) c: [u8; 4],
}

const SWAR_LO: u64 = 0x0101_0101_0101_0101;
const SWAR_HI: u64 = 0x8080_8080_8080_8080;

/* Flag (high bit of each byte) the bytes of x in the set; the lowest flag is
 * the first matching byte of x read little-endian, and is exact. */
#[inline(always)]
fn copy_scan_swar<const LT: bool>(x: u64, set: &CopyScanSet) -> u64 {
    let mut m: u64 = 0;
    if LT {
        m = x.wrapping_sub(SWAR_LO.wrapping_mul(set.lt as u64)) & !x & SWAR_HI;
    }
    for &ck in &set.c {
        let y: u64 = x ^ SWAR_LO.wrapping_mul(ck as u64);
        m |= y.wrapping_sub(SWAR_LO) & !y & SWAR_HI;
    }
    m
}

#[inline(always)]
pub(crate) fn copy_scan_byte<const LT: bool>(b: u8, set: &CopyScanSet) -> bool {
    (LT && b < set.lt) || b == set.c[0] || b == set.c[1] || b == set.c[2] || b == set.c[3]
}

#[inline(always)]
pub(crate) unsafe fn copy_scan_special<const LT: bool>(
    p: *const u8,
    end: *const u8,
    set: &CopyScanSet,
) -> *const u8 {
    #[cfg(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_feature = "neon")
    ))]
    if end.offset_from(p) >= size_of::<Vector8>() as isize {
        let mut p: *const u8 = p;
        const VL: usize = size_of::<Vector8>();
        let vlt: Vector8 = vector8_broadcast(set.lt.wrapping_sub(1));
        let v0: Vector8 = vector8_broadcast(set.c[0]);
        let v1: Vector8 = vector8_broadcast(set.c[1]);
        let v2: Vector8 = vector8_broadcast(set.c[2]);
        let v3: Vector8 = vector8_broadcast(set.c[3]);
        let vmatch = |q: *const u8| -> Vector8 {
            let mut chunk: Vector8 = core::mem::zeroed();
            vector8_load(&raw mut chunk, q);
            let mut m: Vector8 = vector8_or(
                vector8_or(vector8_eq(chunk, v0), vector8_eq(chunk, v1)),
                vector8_or(vector8_eq(chunk, v2), vector8_eq(chunk, v3)),
            );
            if LT {
                m = vector8_or(m, vector8_eq(vector8_min(chunk, vlt), chunk));
            }
            m
        };
        loop {
            let m: Vector8 = vmatch(p);
            if vector8_is_highbit_set(m) {
                return p.add(vector8_highbit_mask(m).trailing_zeros() as usize);
            }
            p = p.add(VL);
            if (end.offset_from(p) as usize) < VL {
                break;
            }
        }
        if p == end {
            return end;
        }
        /* the last VL bytes, overlapping bytes already known not to match */
        let q: *const u8 = end.sub(VL);
        let m: Vector8 = vmatch(q);
        if vector8_is_highbit_set(m) {
            return q.add(vector8_highbit_mask(m).trailing_zeros() as usize);
        }
        return end;
    }

    copy_scan_special_words::<LT>(p, end, set)
}

/* copy_scan_special() without vectors: what it does for all of [p, end) on a
 * platform without SSE2 or NEON, and for a range shorter than a vector on
 * the others.  The same result for any range (port/perf/x86-check tests
 * both against a byte-by-byte search). */
#[inline(always)]
pub(crate) unsafe fn copy_scan_special_words<const LT: bool>(
    mut p: *const u8,
    end: *const u8,
    set: &CopyScanSet,
) -> *const u8 {
    let base: *const u8 = p;

    while end.offset_from(p) >= 8 {
        let m: u64 = copy_scan_swar::<LT>(u64::from_le((p as *const u64).read_unaligned()), set);
        if m != 0 {
            return p.add((m.trailing_zeros() / 8) as usize);
        }
        p = p.add(8);
    }
    if p == end {
        return end;
    }
    if end.offset_from(base) >= 8 {
        /* the last 8 bytes, overlapping bytes already known not to match */
        let q: *const u8 = end.sub(8);
        let m: u64 = copy_scan_swar::<LT>(u64::from_le((q as *const u64).read_unaligned()), set);
        if m != 0 {
            return q.add((m.trailing_zeros() / 8) as usize);
        }
        return end;
    }
    if end.offset_from(p) >= 4 {
        /* 4 to 7 bytes in all: the same with two overlapping 4-byte words */
        let m: u64 =
            copy_scan_swar::<LT>(u32::from_le((p as *const u32).read_unaligned()) as u64, set)
                & 0x8080_8080;
        if m != 0 {
            return p.add((m.trailing_zeros() / 8) as usize);
        }
        let q: *const u8 = end.sub(4);
        let m: u64 =
            copy_scan_swar::<LT>(u32::from_le((q as *const u32).read_unaligned()) as u64, set)
                & 0x8080_8080;
        if m != 0 {
            return q.add((m.trailing_zeros() / 8) as usize);
        }
        return end;
    }
    while p < end {
        if copy_scan_byte::<LT>(*p, set) {
            return p;
        }
        p = p.add(1);
    }
    end
}

/* PERF: memcpy of n bytes, without a call for the short runs that COPY
 * moves most of the time.  Same bytes as memcpy; the ranges must not
 * overlap. */
#[inline(always)]
pub(crate) unsafe fn copy_small_memcpy(dst: *mut u8, src: *const u8, n: usize) {
    if n > 32 {
        core::ptr::copy_nonoverlapping(src, dst, n);
    } else if n >= 16 {
        let a: u128 = (src as *const u128).read_unaligned();
        let b: u128 = (src.add(n - 16) as *const u128).read_unaligned();
        (dst as *mut u128).write_unaligned(a);
        (dst.add(n - 16) as *mut u128).write_unaligned(b);
    } else if n >= 8 {
        let a: u64 = (src as *const u64).read_unaligned();
        let b: u64 = (src.add(n - 8) as *const u64).read_unaligned();
        (dst as *mut u64).write_unaligned(a);
        (dst.add(n - 8) as *mut u64).write_unaligned(b);
    } else if n >= 4 {
        let a: u32 = (src as *const u32).read_unaligned();
        let b: u32 = (src.add(n - 4) as *const u32).read_unaligned();
        (dst as *mut u32).write_unaligned(a);
        (dst.add(n - 4) as *mut u32).write_unaligned(b);
    } else {
        let mut i: usize = 0;
        while i < n {
            *dst.add(i) = *src.add(i);
            i += 1;
        }
    }
}
