//! PERF: json_lex_skip_chunks(), the chunked scan of json_lex_string
//! (jsonapi.rs), in a file of its own so that port/perf/x86-check can compile
//! it unchanged into a host-side test (it compares it with a byte-by-byte
//! reference on x86-64 and arm64).  It uses nothing but `core` and the
//! Vector8 twins of port/simd.h.

use core::ffi::c_char;
use core::mem::size_of;

use pg_sys::{Vector8, uint8, vector8_has, vector8_has_le, vector8_load};

/*
 * The loop of json_lex_string that skips, sizeof(Vector8) bytes at a time,
 * the chunks of a string with no byte that needs special handling, starting
 * at p: it returns the start of the first chunk that has a '\\', a '"' or a
 * byte <= 31, or the first position at which fewer than sizeof(Vector8)
 * bytes are left before end (the byte loop of json_lex_string does the rest).
 *
 * (end - sizeof(Vector8) may point before the input, as in the C)
 *
 * PERF: 19.0 calls pg_lfind8 twice and pg_lfind8_le once per chunk, each
 * loading the same sizeof(Vector8) bytes and stopping at the first hit.  Load
 * the chunk once and test all three; the loop stops at the same chunk, so p
 * ends at the same place.
 */
#[inline(always)]
pub(crate) unsafe fn json_lex_skip_chunks(
    mut p: *const c_char,
    end: *const c_char,
) -> *const c_char {
    while p < end.wrapping_sub(size_of::<Vector8>()) {
        let mut chunk: Vector8 = core::mem::zeroed();

        vector8_load(&raw mut chunk, p.cast::<uint8>());
        if vector8_has(chunk, b'\\') | vector8_has(chunk, b'"') | vector8_has_le(chunk, 31) {
            break;
        }
        p = p.add(size_of::<Vector8>());
    }
    p
}
