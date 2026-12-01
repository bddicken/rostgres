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
/// #define PG_VALID_ENCODING(_enc) \
///         ((_enc) >= 0 && (_enc) < _PG_LAST_ENCODING_ && !PG_UNUSED_ENCODING(_enc))
/// ```
#[inline(always)]
pub fn PG_VALID_ENCODING(_enc: c_int) -> bool {
    _enc >= 0 && _enc < _PG_LAST_ENCODING_ as c_int && !PG_UNUSED_ENCODING(_enc)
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
