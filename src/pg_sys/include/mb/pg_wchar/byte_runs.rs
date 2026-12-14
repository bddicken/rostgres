//! PERF: byte-run helpers of pg_wchar.rs, in a file of their own so that
//! port/perf/x86-check can compile them unchanged into a host-side test
//! (it compares them with byte-by-byte references on x86-64 and arm64).
//! They use nothing but `core`.

use core::ffi::c_char;

/*
 * PERF: helpers for the character-counting loops (mbutils.rs, varlena.rs,
 * like.rs, oracle_compat.rs).  They have no counterpart in pg_wchar.h.
 *
 * What makes them usable for every server encoding: the mblen function of
 * every entry of pg_wchar_table (wchar.rs) returns 1 for a first byte below
 * 0x80, NUL included -- pg_ascii_mblen and pg_latin1_mblen always return 1;
 * the EUC, Johab, UTF8, SJIS, Big5, GBK, UHC and GB18030 ones return 1
 * whenever the high bit of the first byte is clear (GB18030 looks at the
 * second byte only when it is set).  So a loop that advances one character
 * at a time through bytes below 0x80 advances one byte at a time, and can
 * consume a whole run of them in one step.  A length of 1 never exceeds
 * a remaining length of at least 1, so the bounded mblen variants
 * (pg_mblen_with_len, pg_mblen_range) never raise an error there either.
 */

const PERF_ONES: u64 = 0x0101_0101_0101_0101;
const PERF_HIGH: u64 = 0x8080_8080_8080_8080;

/// PERF: the number of leading bytes of `s[0..len)` that are below 0x80 and
/// not NUL.  Reads only bytes inside `s[0..len)`.
///
/// Eight bytes at a time: all eight are in 0x01..=0x7F iff no high bit is
/// set and, adding 0x7F to each byte (no byte can carry into the next one
/// when all are at most 0x7F), every byte reaches 0x80 or more, i.e. was at
/// least 1.  When some high bit is set the second test may see carries, but
/// the word is rejected by the first test anyway.  A rejected word, and the
/// tail shorter than eight bytes, are examined byte by byte.
#[inline(always)]
pub unsafe fn pg_ascii_nonzero_prefix_len(s: *const c_char, len: usize) -> usize {
    let mut i: usize = 0;

    while len - i >= 8 {
        let w: u64 = u64::from_ne_bytes((s.add(i) as *const [u8; 8]).read_unaligned());

        if ((w | !w.wrapping_add(0x7F * PERF_ONES)) & PERF_HIGH) != 0 {
            break;
        }
        i += 8;
    }
    while i < len {
        let b: u8 = *s.add(i) as u8;

        if b == 0 || b >= 0x80 {
            break;
        }
        i += 1;
    }
    i
}

/// PERF: the number of leading bytes of `s[0..len)` that are below 0x80
/// (NUL included).  Reads only bytes inside `s[0..len)`.
#[inline(always)]
pub unsafe fn pg_ascii_prefix_len(s: *const c_char, len: usize) -> usize {
    let mut i: usize = 0;

    while len - i >= 8 {
        let w: u64 = u64::from_ne_bytes((s.add(i) as *const [u8; 8]).read_unaligned());

        if (w & PERF_HIGH) != 0 {
            break;
        }
        i += 8;
    }
    while i < len {
        if (*s.add(i) as u8) >= 0x80 {
            break;
        }
        i += 1;
    }
    i
}

/// PERF: the offset of the first byte equal to `c` in `s[0..len)`, or `len`
/// if there is none: what a byte-by-byte loop or memchr() finds.  Reads only
/// bytes inside `s[0..len)`.  Inline, for the short spans of the LIKE and
/// text-search loops, where a call of memchr() costs more than the search.
///
/// Eight bytes at a time, in little-endian order whatever the platform: x
/// = w ^ (c in every byte) has a zero byte exactly where w has a c, and
/// (x - 0x01..01) & !x & 0x80..80 is nonzero iff x has a zero byte, its
/// lowest set bit in the lowest such byte (a borrow can only mark bytes
/// above a zero byte, never below one).
#[inline(always)]
pub unsafe fn pg_find_byte(s: *const c_char, len: usize, c: c_char) -> usize {
    let pat: u64 = PERF_ONES.wrapping_mul(c as u8 as u64);
    let mut i: usize = 0;

    while len - i >= 8 {
        let x: u64 = u64::from_le_bytes((s.add(i) as *const [u8; 8]).read_unaligned()) ^ pat;
        let z: u64 = x.wrapping_sub(PERF_ONES) & !x & PERF_HIGH;

        if z != 0 {
            return i + (z.trailing_zeros() / 8) as usize;
        }
        i += 8;
    }
    while i < len {
        if *s.add(i) == c {
            break;
        }
        i += 1;
    }
    i
}

/// PERF: the offset of the first `y` in `s[0..len)` with `s[y] == c0` and
/// either `y + 1 == len` or `s[y + 1] == c1`; `len` if there is none.
/// Reads only bytes inside `s[0..len)`.  Eight positions at a time: with w0
/// the eight bytes at `i` and w1 those at `i + 1` (both inside the span while
/// `i + 9 <= len`), x = (w0 ^ c0..c0) | (w1 ^ c1..c1) has a zero byte exactly
/// at the positions where both bytes match; the lowest is found as in
/// pg_find_byte().  The last position of the span, which has no next byte,
/// is only ever examined by the byte loop.
#[inline(always)]
pub unsafe fn pg_find_byte_pair(s: *const c_char, len: usize, c0: c_char, c1: c_char) -> usize {
    let pat0: u64 = PERF_ONES.wrapping_mul(c0 as u8 as u64);
    let pat1: u64 = PERF_ONES.wrapping_mul(c1 as u8 as u64);
    let mut i: usize = 0;

    while len - i >= 9 {
        let w0: u64 = u64::from_le_bytes((s.add(i) as *const [u8; 8]).read_unaligned());
        let w1: u64 = u64::from_le_bytes((s.add(i + 1) as *const [u8; 8]).read_unaligned());
        let x: u64 = (w0 ^ pat0) | (w1 ^ pat1);
        let z: u64 = x.wrapping_sub(PERF_ONES) & !x & PERF_HIGH;

        if z != 0 {
            return i + (z.trailing_zeros() / 8) as usize;
        }
        i += 8;
    }
    while i < len {
        if *s.add(i) == c0 && (i + 1 == len || *s.add(i + 1) == c1) {
            break;
        }
        i += 1;
    }
    i
}
