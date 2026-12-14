//! x86-check: differential test of the byte-scanning routines of the
//! performance work (port/perf/RESULTS.md), on the target it is built for.
//!
//! The routines are compiled from their own source files in the server tree
//! (by `#[path]`, below), not copied, so the test cannot go stale.  Each is
//! compared with a byte-by-byte reference written here; where a routine has
//! a vector path (SSE2 on x86-64, NEON on arm64) and a word-at-a-time
//! fallback, both are compared with the reference.  Inputs: every length
//! from 0 to 130 at every alignment from 0 to 15, with every byte value at
//! every position on a neutral background (and a second, later, match to
//! check that the first is found), then millions of random inputs from a
//! fixed seed.  The first difference stops the run with a description of the
//! input; exit status 0 means no difference.
//!
//! The routines see this crate as `pg_sys` (`extern crate self` below) and
//! find in its root the few `pg_sys` names they use: the Vector8 twins of
//! port/simd.h, included from src/pg_sys/include/port/simd.rs, and the C
//! integer types.  ASSERT_CHECKING is on, so the Vector8 functions also
//! check themselves against their own byte loops, as in a cassert build.

#![allow(dead_code)]

extern crate self as pg_sys;

use std::process::exit;

pub type uint8 = u8;
pub type uint32 = u32;
pub type uint64 = u64;
pub type int64 = i64;
pub type Size = usize;

pub const ASSERT_CHECKING: bool = true;

/* used by the USE_NO_SIMD branches of simd.rs */
pub const fn UINT64CONST(x: uint64) -> uint64 {
    x
}

pub mod libc {
    use core::ffi::c_void;

    pub unsafe fn memcpy(dest: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
        unsafe { core::ptr::copy_nonoverlapping(src.cast::<u8>(), dest.cast::<u8>(), n) };
        dest
    }
}

macro_rules! Assert {
    ($condition:expr) => {
        if $crate::ASSERT_CHECKING && !($condition) {
            panic!(concat!("Assert failed: ", stringify!($condition)));
        }
    };
}

#[path = "../../../../src/pg_sys/include/port/simd.rs"]
pub mod simd;
pub use simd::*;

#[path = "../../../../src/pg_sys/include/mb/pg_wchar/byte_runs.rs"]
mod byte_runs;
#[path = "../../../../src/backend/commands/copy/scan.rs"]
mod copy_scan;
#[path = "../../../../src/backend/utils/adt/json/escape_scan.rs"]
mod json_escape_scan;
#[path = "../../../../src/common/jsonapi/string_scan.rs"]
mod jsonapi_string_scan;

use byte_runs::{
    pg_ascii_nonzero_prefix_len, pg_ascii_prefix_len, pg_find_byte, pg_find_byte_pair,
};
use copy_scan::{CopyScanSet, copy_scan_special, copy_scan_special_words, copy_small_memcpy};
use json_escape_scan::json_needs_escape;
use jsonapi_string_scan::json_lex_skip_chunks;

const MAXLEN: usize = 130;
const VSIZE: usize = size_of::<Vector8>();

/* A buffer whose start is 64-byte aligned, so that offset k is aligned k
 * modulo 16. */
#[repr(C, align(64))]
struct Buf([u8; 512]);

/* xorshift64*: a fixed sequence, the same on every platform */
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn fail(what: &str, s: &[u8], align: usize, detail: String) -> ! {
    eprintln!(
        "x86-check: DIFFERENCE in {what} on {}",
        std::env::consts::ARCH
    );
    eprintln!("  len {} align {align}: {detail}", s.len());
    eprintln!("  bytes {s:02x?}");
    exit(1);
}

/* ---- references: one byte at a time ---- */

fn ref_ascii_nonzero_prefix_len(s: &[u8]) -> usize {
    s.iter()
        .position(|&b| b == 0 || b >= 0x80)
        .unwrap_or(s.len())
}

fn ref_ascii_prefix_len(s: &[u8]) -> usize {
    s.iter().position(|&b| b >= 0x80).unwrap_or(s.len())
}

fn ref_find_byte(s: &[u8], c: u8) -> usize {
    s.iter().position(|&b| b == c).unwrap_or(s.len())
}

fn ref_find_byte_pair(s: &[u8], c0: u8, c1: u8) -> usize {
    (0..s.len())
        .find(|&y| s[y] == c0 && (y + 1 == s.len() || s[y + 1] == c1))
        .unwrap_or(s.len())
}

fn ref_copy_scan(s: &[u8], lt: bool, set: &CopyScanSet) -> usize {
    s.iter()
        .position(|&b| (lt && b < set.lt) || set.c.contains(&b))
        .unwrap_or(s.len())
}

fn json_special(b: u8) -> bool {
    b <= 0x1F || b == b'"' || b == b'\\'
}

fn ref_json_needs_escape(s: &[u8]) -> bool {
    s.iter().any(|&b| json_special(b))
}

/* 19.0's loop in json_lex_string: while p < end - sizeof(Vector8), skip the
 * chunk at p unless pg_lfind8('\\'), pg_lfind8('"') or pg_lfind8_le(31)
 * finds something in it. */
fn ref_json_lex_skip_chunks(s: &[u8]) -> usize {
    let mut i = 0;
    while i + VSIZE < s.len() {
        if s[i..i + VSIZE].iter().any(|&b| json_special(b)) {
            break;
        }
        i += VSIZE;
    }
    i
}

/* ---- one input against every routine ---- */

/* the sets of bytes that COPY's callers scan for (copyto.rs,
 * copyfromparse.rs), with tab and '"' as delimiter and quote; the first is
 * the only one with LT */
const COPY_SETS: [(bool, CopyScanSet); 6] = [
    (
        true,
        CopyScanSet {
            lt: 0x20,
            c: [b'\\', b'\t', b'\t', b'\t'],
        },
    ),
    (
        false,
        CopyScanSet {
            lt: 0,
            c: [b',', b'"', b'\n', b'\r'],
        },
    ),
    (
        false,
        CopyScanSet {
            lt: 0,
            c: [b'"', b'"', b'"', b'"'],
        },
    ),
    (
        false,
        CopyScanSet {
            lt: 0,
            c: *b"\n\r\\\\",
        },
    ),
    (
        false,
        CopyScanSet {
            lt: 0,
            c: [b'\t', b'\\', b'\t', b'\\'],
        },
    ),
    (
        false,
        CopyScanSet {
            lt: 0,
            c: [b',', b'"', b',', b'"'],
        },
    ),
];

struct Counts {
    calls: u64,
}

fn check_copy_set(s: &[u8], align: usize, lt: bool, set: &CopyScanSet, n: &mut Counts) {
    let want = ref_copy_scan(s, lt, set);
    let p = s.as_ptr();
    let end = p.wrapping_add(s.len());
    let (got, got_words) = unsafe {
        if lt {
            (
                copy_scan_special::<true>(p, end, set),
                copy_scan_special_words::<true>(p, end, set),
            )
        } else {
            (
                copy_scan_special::<false>(p, end, set),
                copy_scan_special_words::<false>(p, end, set),
            )
        }
    };
    let got = unsafe { got.offset_from(p) } as usize;
    let got_words = unsafe { got_words.offset_from(p) } as usize;
    if got != want {
        fail(
            "copy_scan_special",
            s,
            align,
            format!(
                "LT {lt} lt {:#x} c {:02x?}: {got}, reference {want}",
                set.lt, set.c
            ),
        );
    }
    if got_words != want {
        fail(
            "copy_scan_special_words",
            s,
            align,
            format!(
                "LT {lt} lt {:#x} c {:02x?}: {got_words}, reference {want}",
                set.lt, set.c
            ),
        );
    }
    n.calls += 2;
}

/* everything that takes just the bytes (and, for the searches, the given
 * byte values) */
fn check_all(s: &[u8], align: usize, c0: u8, c1: u8, n: &mut Counts) {
    let p = s.as_ptr();
    let len = s.len();
    unsafe {
        let got = pg_ascii_nonzero_prefix_len(p.cast(), len);
        let want = ref_ascii_nonzero_prefix_len(s);
        if got != want {
            fail(
                "pg_ascii_nonzero_prefix_len",
                s,
                align,
                format!("{got}, reference {want}"),
            );
        }
        let got = pg_ascii_prefix_len(p.cast(), len);
        let want = ref_ascii_prefix_len(s);
        if got != want {
            fail(
                "pg_ascii_prefix_len",
                s,
                align,
                format!("{got}, reference {want}"),
            );
        }
        let got = pg_find_byte(p.cast(), len, c0 as i8 as _);
        let want = ref_find_byte(s, c0);
        if got != want {
            fail(
                "pg_find_byte",
                s,
                align,
                format!("c {c0:#x}: {got}, reference {want}"),
            );
        }
        let got = pg_find_byte_pair(p.cast(), len, c0 as i8 as _, c1 as i8 as _);
        let want = ref_find_byte_pair(s, c0, c1);
        if got != want {
            fail(
                "pg_find_byte_pair",
                s,
                align,
                format!("c0 {c0:#x} c1 {c1:#x}: {got}, reference {want}"),
            );
        }
        let got = json_needs_escape(p, len);
        let want = ref_json_needs_escape(s);
        if got != want {
            fail(
                "json_needs_escape",
                s,
                align,
                format!("{got}, reference {want}"),
            );
        }
        let end = p.wrapping_add(len).cast::<core::ffi::c_char>();
        let got = json_lex_skip_chunks(p.cast(), end).offset_from(p.cast()) as usize;
        let want = ref_json_lex_skip_chunks(s);
        if got != want {
            fail(
                "json_lex_skip_chunks",
                s,
                align,
                format!("{got}, reference {want}"),
            );
        }
    }
    n.calls += 6;
    for (lt, set) in &COPY_SETS {
        check_copy_set(s, align, *lt, set, n);
    }
    /* a set made of the bytes searched for, with and without LT */
    let lt = (c1 & 0x7F) + 1;
    check_copy_set(
        s,
        align,
        false,
        &CopyScanSet {
            lt: 0,
            c: [c0, c1, c0, c0],
        },
        n,
    );
    check_copy_set(
        s,
        align,
        true,
        &CopyScanSet {
            lt,
            c: [c0, c0, c1, c1],
        },
        n,
    );
}

fn check_memcpy(src: &[u8], align: usize, dalign: usize, n: &mut Counts) {
    let mut dst = Buf([0xA5; 512]);
    let d = &mut dst.0[dalign..dalign + src.len() + 16];
    unsafe { copy_small_memcpy(d.as_mut_ptr(), src.as_ptr(), src.len()) };
    if &d[..src.len()] != src || d[src.len()..].iter().any(|&b| b != 0xA5) {
        fail(
            "copy_small_memcpy",
            src,
            align,
            format!("destination alignment {dalign}"),
        );
    }
    n.calls += 1;
}

/* ---- inputs against an inaccessible page, to catch over-reads ---- */

mod guard {
    use core::ffi::{c_int, c_void};

    unsafe extern "C" {
        fn mmap(
            addr: *mut c_void,
            len: usize,
            prot: c_int,
            flags: c_int,
            fd: c_int,
            off: i64,
        ) -> *mut c_void;
        fn mprotect(addr: *mut c_void, len: usize, prot: c_int) -> c_int;
    }

    const PROT_NONE: c_int = 0;
    const PROT_READ: c_int = 1;
    const PROT_WRITE: c_int = 2;
    const MAP_PRIVATE: c_int = 2;
    #[cfg(target_os = "linux")]
    const MAP_ANON: c_int = 0x20;
    #[cfg(target_os = "macos")]
    const MAP_ANON: c_int = 0x1000;

    /* a multiple of every page size in use (4, 16 and 64 kB) */
    pub const CHUNK: usize = 65536;

    /* three chunks, the first and the last inaccessible: the middle one
     * starts right after an inaccessible page and ends right before one */
    pub fn middle() -> *mut u8 {
        unsafe {
            let base = mmap(
                core::ptr::null_mut(),
                3 * CHUNK,
                PROT_READ | PROT_WRITE,
                MAP_PRIVATE | MAP_ANON,
                -1,
                0,
            );
            assert!(base as isize != -1, "mmap failed");
            let base = base.cast::<u8>();
            assert!(
                mprotect(base.cast(), CHUNK, PROT_NONE) == 0,
                "mprotect failed"
            );
            assert!(
                mprotect(base.add(2 * CHUNK).cast(), CHUNK, PROT_NONE) == 0,
                "mprotect failed"
            );
            base.add(CHUNK)
        }
    }
}

/* Every length to 300, every byte value at every position (on the 'a'
 * background), the input once ending at the inaccessible page and once
 * starting right after the other one: a routine that reads a byte outside
 * its range stops the run with a segmentation fault. */
fn check_guarded(n: &mut Counts) {
    let mid = guard::middle();
    for len in 0..=300usize {
        for at_end in [true, false] {
            let start = if at_end {
                unsafe { mid.add(guard::CHUNK - len) }
            } else {
                mid
            };
            let s = unsafe { core::slice::from_raw_parts_mut(start, len) };
            for pos in 0..len.max(1) {
                for val in [0x00, 0x1F, b'"', b'\\', b'\t', b'a', 0x7F, 0x80, 0xC3, 0xFF] {
                    s.fill(b'a');
                    if len > 0 {
                        s[pos] = val;
                    }
                    let align = start as usize % 16;
                    check_all(s, align, val, b'a', n);
                    check_all(s, align, b'z', val, n);
                    let mut dst = vec![0u8; len];
                    unsafe { copy_small_memcpy(dst.as_mut_ptr(), s.as_ptr(), len) };
                    if dst != *s {
                        fail("copy_small_memcpy", s, align, "guarded".into());
                    }
                }
            }
        }
    }
}

/* ---- the Vector8 twins themselves, against their definitions ---- */

fn check_vector8(v: &[u8; 16], c: u8, n: &mut Counts) {
    let lanes = &v[..VSIZE];
    unsafe {
        let mut a: Vector8 = core::mem::zeroed();
        vector8_load(&raw mut a, v.as_ptr());
        let mut back = [0u8; 16];
        core::ptr::copy_nonoverlapping((&raw const a).cast::<u8>(), back.as_mut_ptr(), VSIZE);
        if back[..VSIZE] != *lanes {
            fail(
                "vector8_load",
                lanes,
                0,
                format!("read back {:02x?}", &back[..VSIZE]),
            );
        }
        let has = vector8_has(a, c);
        if has != lanes.contains(&c) {
            fail("vector8_has", lanes, 0, format!("c {c:#x}: {has}"));
        }
        let has_le = vector8_has_le(a, c);
        if has_le != lanes.iter().any(|&b| b <= c) {
            fail("vector8_has_le", lanes, 0, format!("c {c:#x}: {has_le}"));
        }
        let high = vector8_is_highbit_set(a);
        if high != lanes.iter().any(|&b| b >= 0x80) {
            fail("vector8_is_highbit_set", lanes, 0, format!("{high}"));
        }
        #[cfg(any(
            target_arch = "x86_64",
            all(target_arch = "aarch64", target_feature = "neon")
        ))]
        {
            let lane_bytes = |x: Vector8| -> [u8; 16] {
                let mut out = [0u8; 16];
                core::ptr::copy_nonoverlapping((&raw const x).cast::<u8>(), out.as_mut_ptr(), 16);
                out
            };
            let bc = vector8_broadcast(c);
            let eq = lane_bytes(vector8_eq(a, bc));
            let min = lane_bytes(vector8_min(a, bc));
            let or = lane_bytes(vector8_or(a, bc));
            let mut mask_want: u32 = 0;
            for i in 0..16 {
                if eq[i] != if v[i] == c { 0xFF } else { 0 } {
                    fail("vector8_eq", lanes, 0, format!("c {c:#x}: {eq:02x?}"));
                }
                if min[i] != v[i].min(c) {
                    fail("vector8_min", lanes, 0, format!("c {c:#x}: {min:02x?}"));
                }
                if or[i] != v[i] | c {
                    fail("vector8_or", lanes, 0, format!("c {c:#x}: {or:02x?}"));
                }
                if v[i] >= 0x80 {
                    mask_want |= 1 << i;
                }
            }
            let mask = vector8_highbit_mask(a);
            if mask != mask_want {
                fail(
                    "vector8_highbit_mask",
                    lanes,
                    0,
                    format!("{mask:#06x}, reference {mask_want:#06x}"),
                );
            }
            let ge = vector8_has_ge(a, c);
            if ge != v.iter().any(|&b| b >= c) {
                fail("vector8_has_ge", lanes, 0, format!("c {c:#x}: {ge}"));
            }
        }
    }
    n.calls += 1;
}

fn main() {
    let simd = if cfg!(target_arch = "x86_64") {
        "SSE2"
    } else if cfg!(all(target_arch = "aarch64", target_feature = "neon")) {
        "NEON"
    } else {
        "none (USE_NO_SIMD)"
    };
    let random_inputs: u64 = std::env::args()
        .nth(1)
        .map(|a| a.parse().expect("usage: x86_check [random inputs]"))
        .unwrap_or(3_000_000);
    println!(
        "x86-check: {} {}-endian, Vector8 {} bytes, SIMD {simd}",
        std::env::consts::ARCH,
        if cfg!(target_endian = "little") {
            "little"
        } else {
            "big"
        },
        VSIZE
    );
    let mut n = Counts { calls: 0 };
    let mut buf = Buf([0; 512]);

    /* 1. Every position of an interesting byte, at every length and
     * alignment, on backgrounds that match nothing ('a'), and that only some
     * routines stop at (0xC3, a UTF-8 lead byte, and 0x7F).  The bytes are
     * those some routine looks for, those next to them and those with the
     * high bit set; all 256 byte values where the alignment equals the
     * position modulo 16 (so every value is tried at every position and at
     * every alignment).  With a second copy of the byte 17 bytes later, so
     * that the first match must win. */
    const INTERESTING: [u8; 26] = [
        0x00, 0x01, 0x08, 0x09, 0x0A, 0x0D, 0x1E, 0x1F, 0x20, 0x21, b'"', b',', b'[', b'\\', b']',
        b'a', b'b', 0x7E, 0x7F, 0x80, 0x81, 0xBF, 0xC0, 0xC3, 0xFE, 0xFF,
    ];
    for bg in [b'a', 0xC3, 0x7F] {
        for len in 0..=MAXLEN {
            for align in 0..16 {
                for pos in 0..len.max(1) {
                    let all = bg == b'a' && pos % 16 == align;
                    for val in 0..=255u8 {
                        if !all && !INTERESTING.contains(&val) {
                            continue;
                        }
                        let s = &mut buf.0[align..align + len];
                        s.fill(bg);
                        if len > 0 {
                            s[pos] = val;
                            if pos + 17 < len {
                                s[pos + 17] = val;
                            }
                        }
                        let s = &buf.0[align..align + len];
                        let c1 = if pos + 1 < len { s[pos + 1] } else { b'b' };
                        check_all(s, align, val, c1, &mut n);
                        check_all(s, align, val, val, &mut n);
                    }
                }
            }
        }
    }
    println!("  exhaustive positions: {} calls", n.calls);

    /* 2. copy_small_memcpy: every length and both alignments */
    for len in 0..=MAXLEN {
        for align in 0..16 {
            for dalign in 0..16 {
                let s = &mut buf.0[align..align + len];
                for (i, b) in s.iter_mut().enumerate() {
                    *b = (i as u8).wrapping_mul(37).wrapping_add(align as u8);
                }
                check_memcpy(&buf.0[align..align + len], align, dalign, &mut n);
            }
        }
    }

    /* 3. The Vector8 twins: every lane and every comparison value */
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for c in 0..=255u8 {
        for lane in 0..16 {
            for val in 0..=255u8 {
                let mut v = [b'a'; 16];
                v[lane] = val;
                check_vector8(&v, c, &mut n);
            }
        }
        for _ in 0..2000 {
            let mut v = [0u8; 16];
            for b in v.iter_mut() {
                *b = rng.next() as u8;
            }
            check_vector8(&v, c, &mut n);
        }
    }
    println!("  memcpy and Vector8: {} calls", n.calls);

    /* 4. Reads stay inside the range */
    check_guarded(&mut n);
    println!("  next to inaccessible pages: {} calls", n.calls);

    /* 5. Random inputs: lengths to 300, random alignment, bytes drawn mostly
     * from a small alphabet of interesting values so that matches fall at
     * every distance, sometimes uniformly from 0..=255. */
    const ALPHABET: [u8; 16] = [
        b'a', b'a', b'a', b'a', b'z', 0x7F, 0x80, 0xC3, 0xFF, 0x00, 0x1F, 0x20, b'"', b'\\', b'\t',
        b'\n',
    ];
    for _ in 0..random_inputs {
        let len = match rng.below(4) {
            0 => rng.below(17) as usize,
            1 => rng.below(65) as usize,
            _ => rng.below(301) as usize,
        };
        let align = rng.below(16) as usize;
        let density = rng.below(64) + 1;
        let uniform = rng.below(4) == 0;
        let s = &mut buf.0[align..align + len];
        for b in s.iter_mut() {
            *b = if uniform {
                rng.next() as u8
            } else if rng.below(density) == 0 {
                ALPHABET[rng.below(16) as usize]
            } else {
                b'a'
            };
        }
        let s = &buf.0[align..align + len];
        let c0 = if len > 0 && rng.below(2) == 0 {
            s[rng.below(len as u64) as usize]
        } else {
            rng.next() as u8
        };
        let c1 = if rng.below(2) == 0 {
            ALPHABET[rng.below(16) as usize]
        } else {
            rng.next() as u8
        };
        check_all(s, align, c0, c1, &mut n);
        let set = CopyScanSet {
            lt: (rng.below(0x80) + 1) as u8,
            c: [
                ALPHABET[rng.below(16) as usize],
                rng.next() as u8,
                ALPHABET[rng.below(16) as usize],
                c0,
            ],
        };
        check_copy_set(s, align, true, &set, &mut n);
        check_copy_set(s, align, false, &set, &mut n);
    }
    println!("  random inputs: {random_inputs}; {} calls in all", n.calls);
    println!("x86-check: no difference");
}
