//! Twins of the macros and inline functions in src/include/mb/pg_wchar.h.

use core::ffi::*;

use crate::*;

/// `#define PG_UNUSED_ENCODING(_enc) ((_enc) == PG_UNUSED_1)`
///
/// The enumerators of pg_enc are `int` constants in C, so with an `int`
/// argument the comparison is done in `int`.  The bindings give them the
/// enum's underlying type, hence the conversion.
#[inline(always)]
pub fn PG_UNUSED_ENCODING(_enc: c_int) -> bool {
    _enc == PG_UNUSED_1 as c_int
}

/// Please use these tests before access to pg_enc2name_tbl[]
/// or to other places...
///
/// ```c
/// #define PG_VALID_BE_ENCODING(_enc) \
///         ((_enc) >= 0 && (_enc) <= PG_ENCODING_BE_LAST && !PG_UNUSED_ENCODING(_enc))
/// ```
///
/// PG_ENCODING_BE_LAST is `#define PG_ENCODING_BE_LAST PG_KOI8U`, an
/// enumerator, so an `int` constant; bindgen gives it as an i32.
#[inline(always)]
pub fn PG_VALID_BE_ENCODING(_enc: c_int) -> bool {
    _enc >= 0 && _enc <= PG_ENCODING_BE_LAST && !PG_UNUSED_ENCODING(_enc)
}

/// ```c
/// #define PG_ENCODING_IS_CLIENT_ONLY(_enc) \
///         ((_enc) > PG_ENCODING_BE_LAST && (_enc) < _PG_LAST_ENCODING_)
/// ```
///
/// PG_ENCODING_BE_LAST and _PG_LAST_ENCODING_ are enumerators, so `int`
/// constants; with an `int` argument the comparison is done in `int`.
#[inline(always)]
pub fn PG_ENCODING_IS_CLIENT_ONLY(_enc: c_int) -> bool {
    _enc > PG_ENCODING_BE_LAST as c_int && _enc < _PG_LAST_ENCODING_ as c_int
}

/// ```c
/// #define PG_VALID_ENCODING(_enc) \
///         ((_enc) >= 0 && (_enc) < _PG_LAST_ENCODING_ && !PG_UNUSED_ENCODING(_enc))
/// ```
#[inline(always)]
pub fn PG_VALID_ENCODING(_enc: c_int) -> bool {
    _enc >= 0 && _enc < _PG_LAST_ENCODING_ as c_int && !PG_UNUSED_ENCODING(_enc)
}

/// On FE are possible all encodings
///
/// `#define PG_VALID_FE_ENCODING(_enc) PG_VALID_ENCODING(_enc)`
#[inline(always)]
pub fn PG_VALID_FE_ENCODING(_enc: c_int) -> bool {
    PG_VALID_ENCODING(_enc)
}

/*
 * The functions in this list are exported by libpq, and we need to be sure
 * that we know which calls are satisfied by libpq and which are satisfied
 * by static linkage to libpgcommon.  (This is because we might be using a
 * libpq.so that's of a different major version and has encoding IDs that
 * differ from the current version's.)  The nominal function names are what
 * are actually used in and exported by libpq, while the names exported by
 * libpgcommon.a and libpgcommon_srv.a end in "_private".
 *
 * In the backend (!defined(FRONTEND)) the header renames the functions with
 * object-like macros, so the bindings only have the "_private" names.  The
 * aliases below are the twins of those macros.
 */

/// `#define pg_char_to_encoding pg_char_to_encoding_private`
pub use crate::pg_char_to_encoding_private as pg_char_to_encoding;
/// `#define pg_encoding_to_char pg_encoding_to_char_private`
pub use crate::pg_encoding_to_char_private as pg_encoding_to_char;
/// `#define pg_valid_server_encoding pg_valid_server_encoding_private`
pub use crate::pg_valid_server_encoding_private as pg_valid_server_encoding;

/// `static inline bool is_valid_unicode_codepoint(char32_t c)`
#[inline(always)]
pub fn is_valid_unicode_codepoint(c: char32_t) -> bool {
    c > 0 && c <= 0x10FFFF
}

/// `static inline bool is_utf16_surrogate_first(char32_t c)`
#[inline(always)]
pub fn is_utf16_surrogate_first(c: char32_t) -> bool {
    c >= 0xD800 && c <= 0xDBFF
}

/// `static inline bool is_utf16_surrogate_second(char32_t c)`
#[inline(always)]
pub fn is_utf16_surrogate_second(c: char32_t) -> bool {
    c >= 0xDC00 && c <= 0xDFFF
}

/// `static inline char32_t surrogate_pair_to_codepoint(char16_t first, char16_t second)`
///
/// Both char16_t operands are promoted to int; the int sum is converted to
/// char32_t on return.  It cannot overflow: at most 0x10FFFF.
#[inline(always)]
pub fn surrogate_pair_to_codepoint(first: char16_t, second: char16_t) -> char32_t {
    (((first as c_int & 0x3FF) << 10) + 0x10000 + (second as c_int & 0x3FF)) as char32_t
}

/// Convert a UTF-8 character to a Unicode code point.
/// This is a one-character version of pg_utf2wchar_with_len.
///
/// No error checks here, c must point to a long-enough string.
///
/// Each byte is promoted to int before it is masked and shifted, as in C.
#[inline(always)]
pub unsafe fn utf8_to_unicode(c: *const c_uchar) -> char32_t {
    if (*c as c_int & 0x80) == 0 {
        *c.add(0) as char32_t
    } else if (*c as c_int & 0xe0) == 0xc0 {
        (((*c.add(0) as c_int & 0x1f) << 6) | (*c.add(1) as c_int & 0x3f)) as char32_t
    } else if (*c as c_int & 0xf0) == 0xe0 {
        (((*c.add(0) as c_int & 0x0f) << 12)
            | ((*c.add(1) as c_int & 0x3f) << 6)
            | (*c.add(2) as c_int & 0x3f)) as char32_t
    } else if (*c as c_int & 0xf8) == 0xf0 {
        (((*c.add(0) as c_int & 0x07) << 18)
            | ((*c.add(1) as c_int & 0x3f) << 12)
            | ((*c.add(2) as c_int & 0x3f) << 6)
            | (*c.add(3) as c_int & 0x3f)) as char32_t
    } else {
        /* that is an invalid code on purpose */
        0xffffffff
    }
}

/// Map a Unicode code point to UTF-8.  utf8string must have at least
/// unicode_utf8len(c) bytes available.
///
/// Each expression is computed in char32_t (unsigned int) and converted to
/// unsigned char by the assignment, which keeps the low byte.
#[inline(always)]
pub unsafe fn unicode_to_utf8(c: char32_t, utf8string: *mut c_uchar) -> *mut c_uchar {
    if c <= 0x7F {
        *utf8string.add(0) = c as c_uchar;
    } else if c <= 0x7FF {
        *utf8string.add(0) = (0xC0 | ((c >> 6) & 0x1F)) as c_uchar;
        *utf8string.add(1) = (0x80 | (c & 0x3F)) as c_uchar;
    } else if c <= 0xFFFF {
        *utf8string.add(0) = (0xE0 | ((c >> 12) & 0x0F)) as c_uchar;
        *utf8string.add(1) = (0x80 | ((c >> 6) & 0x3F)) as c_uchar;
        *utf8string.add(2) = (0x80 | (c & 0x3F)) as c_uchar;
    } else {
        *utf8string.add(0) = (0xF0 | ((c >> 18) & 0x07)) as c_uchar;
        *utf8string.add(1) = (0x80 | ((c >> 12) & 0x3F)) as c_uchar;
        *utf8string.add(2) = (0x80 | ((c >> 6) & 0x3F)) as c_uchar;
        *utf8string.add(3) = (0x80 | (c & 0x3F)) as c_uchar;
    }

    utf8string
}

/// `#define pg_utf_mblen pg_utf_mblen_private`
///
/// The functions in this list are exported by libpq, and we need to be sure
/// that we know which calls are satisfied by libpq and which are satisfied
/// by static linkage to libpgcommon.  The nominal function names are what
/// are actually used in and exported by libpq, while the names exported by
/// libpgcommon.a and libpgcommon_srv.a end in "_private".
///
/// The header renames it under
/// `#if defined(USE_PRIVATE_ENCODING_FUNCS) || !defined(FRONTEND)`.  Backend
/// code is never FRONTEND, so the twin is unconditional.
#[inline(always)]
pub unsafe fn pg_utf_mblen(s: *const c_uchar) -> c_int {
    pg_utf_mblen_private(s)
}

/* added by m1 */

/// Support macro for encoding conversion functions to validate their
/// arguments.  (This could be made more compact if we included fmgr.h
/// here, but we don't want to do that because this header file is also
/// used by frontends.)
///
/// ```c
/// #define CHECK_ENCODING_CONVERSION_ARGS(srcencoding,destencoding) \
///     check_encoding_conversion_args(PG_GETARG_INT32(0), \
///                                    PG_GETARG_INT32(1), \
///                                    PG_GETARG_INT32(4), \
///                                    (srcencoding), \
///                                    (destencoding))
/// ```
///
/// `fcinfo`, implicit in the C, is passed explicitly (port/RULES.md section
/// 4).  The callers pass `pg_enc` enumerators, `int` constants in C, as
/// `c_int`.
#[inline(always)]
pub unsafe fn CHECK_ENCODING_CONVERSION_ARGS(
    fcinfo: FunctionCallInfo,
    srcencoding: c_int,
    destencoding: c_int,
) {
    check_encoding_conversion_args(
        PG_GETARG_INT32(fcinfo, 0),
        PG_GETARG_INT32(fcinfo, 1),
        PG_GETARG_INT32(fcinfo, 4),
        srcencoding,
        destencoding,
    )
}

/* added by c2 */

/// SJIS validation macros
///
/// `#define ISSJISHEAD(c) (((c) >= 0x81 && (c) <= 0x9f) || ((c) >= 0xe0 && (c) <= 0xfc))`
///
/// The macro takes any integer; its one caller (wchar.c) passes an
/// `unsigned char`, which is promoted to int for the comparisons.  The
/// value is a `||` of comparisons, so 0 or 1, and the caller uses it as a
/// truth value (port/RULES.md section 4).
#[inline(always)]
pub fn ISSJISHEAD(c: c_uchar) -> bool {
    (c as c_int >= 0x81 && c as c_int <= 0x9f) || (c as c_int >= 0xe0 && c as c_int <= 0xfc)
}

/// `#define ISSJISTAIL(c) (((c) >= 0x40 && (c) <= 0x7e) || ((c) >= 0x80 && (c) <= 0xfc))`
///
/// As ISSJISHEAD.
#[inline(always)]
pub fn ISSJISTAIL(c: c_uchar) -> bool {
    (c as c_int >= 0x40 && c as c_int <= 0x7e) || (c as c_int >= 0x80 && c as c_int <= 0xfc)
}

/* added by c3 */

/// Number of bytes needed to represent the given char in UTF8.
///
/// ```c
/// static inline int
/// unicode_utf8len(char32_t c)
/// {
///     if (c <= 0x7F)
///         return 1;
///     else if (c <= 0x7FF)
///         return 2;
///     else if (c <= 0xFFFF)
///         return 3;
///     else
///         return 4;
/// }
/// ```
#[inline(always)]
pub fn unicode_utf8len(c: char32_t) -> c_int {
    if c <= 0x7F {
        1
    } else if c <= 0x7FF {
        2
    } else if c <= 0xFFFF {
        3
    } else {
        4
    }
}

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
