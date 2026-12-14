//! PERF: json_needs_escape(), the scan of escape_json_with_len's fast path
//! (json.rs), in a file of its own so that port/perf/x86-check can compile
//! it unchanged into a host-side test (it compares it with a byte-by-byte
//! reference on x86-64 and arm64).  It uses nothing but `core` and the
//! Vector8 twins of port/simd.h.

use core::mem::zeroed;

use pg_sys::{Vector8, vector8_has, vector8_has_le, vector8_load};

/*
 * PERF: helper for the fast path of escape_json_with_len (no counterpart in
 * 19.0).  True when one of the 'len' bytes at 's' is one that
 * escape_json_char rewrites: a byte <= 0x1F, '"' or '\\'.  Every other byte,
 * including those >= 0x80, escape_json_char appends unchanged.
 */
#[inline(always)]
pub(crate) unsafe fn json_needs_escape(s: *const u8, len: usize) -> bool {
    #[inline(always)]
    fn special(c: u8) -> bool {
        c <= 0x1F || c == b'"' || c == b'\\'
    }

    let vsize = size_of::<Vector8>();
    let mut i: usize = 0;

    if len >= vsize {
        let mut chunk: Vector8 = zeroed();

        while i + vsize <= len {
            vector8_load(&raw mut chunk, s.add(i));
            if vector8_has_le(chunk, 0x1F) | vector8_has(chunk, b'"') | vector8_has(chunk, b'\\') {
                return true;
            }
            i += vsize;
        }
        if i < len {
            /* the last, overlapping, chunk: re-checks some clean bytes */
            vector8_load(&raw mut chunk, s.add(len - vsize));
            return vector8_has_le(chunk, 0x1F)
                | vector8_has(chunk, b'"')
                | vector8_has(chunk, b'\\');
        }
        return false;
    }
    while i < len {
        if special(*s.add(i)) {
            return true;
        }
        i += 1;
    }
    false
}
