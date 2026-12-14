/*-------------------------------------------------------------------------
 *
 * wchar.rs
 *	  Functions for working with multibyte characters in various encodings.
 *
 * Portions Copyright (c) 1998-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/common/wchar.rs
 *
 * Ported from wchar.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

/*
 * The C includes "c.h", <limits.h>, "mb/pg_wchar.h" and "utils/ascii.h";
 * it has no #ifdef FRONTEND of its own.
 *
 * Every function here works on unsigned char, as the C does: a byte is
 * promoted to int (never sign-extended) before it is compared, masked or
 * shifted.  Under the header's `#if defined(USE_PRIVATE_ENCODING_FUNCS) ||
 * !defined(FRONTEND)`, the server's object defines pg_utf_mblen under the
 * name pg_utf_mblen_private (`#define pg_utf_mblen pg_utf_mblen_private`);
 * the Rust is written with that name.
 */

use core::ffi::{c_char, c_int, c_uchar, c_uint};

use pg_sys::libc::{INT_MAX, memchr, strnlen};
use pg_sys::*;

pg_check_decl!(pg_utf_mblen_private(_));
pg_check_decl!(pg_utf8_islegal(_, _));
pg_check_decl!(pg_encoding_set_invalid(_, _));
pg_check_decl!(pg_encoding_mblen(_, _));
pg_check_decl!(pg_encoding_mblen_or_incomplete(_, _, _));
pg_check_decl!(pg_encoding_mblen_bounded(_, _));
pg_check_decl!(pg_encoding_dsplen(_, _));
pg_check_decl!(pg_encoding_verifymbchar(_, _, _));
pg_check_decl!(pg_encoding_verifymbstr(_, _, _));
pg_check_decl!(pg_encoding_max_length(_));

/*
 * In today's multibyte encodings other than UTF8, this two-byte sequence
 * ensures pg_encoding_mblen() == 2 && pg_encoding_verifymbstr() == 0.
 *
 * For historical reasons, several verifychar implementations opt to reject
 * this pair specifically.  Byte pair range constraints, in encoding
 * originator documentation, always excluded this pair.  No core conversion
 * could translate it.  However, longstanding verifychar implementations
 * accepted any non-NUL byte.  big5_to_euc_tw even translates pairs not
 * valid per encoding originator documentation.  To avoid tightening core
 * or non-core conversions in a security patch, we sought this one pair.
 *
 * PQescapeString() historically used spaces for BYTE1; many other values
 * could suffice for BYTE1.
 */
/* #define NONUTF8_INVALID_BYTE0 (0x8d): an int */
const NONUTF8_INVALID_BYTE0: c_int = 0x8d;
/* #define NONUTF8_INVALID_BYTE1 (' '): a character constant, so an int */
const NONUTF8_INVALID_BYTE1: c_int = b' ' as c_int;

/*
 * Operations on multi-byte encodings are driven by a table of helper
 * functions.
 *
 * To add an encoding support, define mblen(), dsplen(), verifychar() and
 * verifystr() for the encoding.  For server-encodings, also define mb2wchar()
 * and wchar2mb() conversion functions.
 *
 * These functions generally assume that their input is validly formed.
 * The "verifier" functions, further down in the file, have to be more
 * paranoid.
 *
 * We expect that mblen() does not need to examine more than the first byte
 * of the character to discover the correct length.  GB18030 is an exception
 * to that rule, though, as it also looks at second byte.  But even that
 * behaves in a predictable way, if you only pass the first byte: it will
 * treat 4-byte encoded characters as two 2-byte encoded characters, which is
 * good enough for all current uses.
 *
 * Note: for the display output of psql to work properly, the return values
 * of the dsplen functions must conform to the Unicode standard. In particular
 * the NUL character is zero width and control characters are generally
 * width -1. It is recommended that non-ASCII encodings refer their ASCII
 * subset to the ASCII routines to ensure consistency.
 */

/* No error-reporting facility.  Ignore incomplete trailing byte sequence. */
/* #define MB2CHAR_NEED_AT_LEAST(len, need) if ((len) < (need)) break */
macro_rules! MB2CHAR_NEED_AT_LEAST {
    ($len:expr, $need:expr) => {
        if ($len) < ($need) {
            break;
        }
    };
}

/*
 * SQL/ASCII
 */
unsafe extern "C" fn pg_ascii2wchar_with_len(
    mut from: *const c_uchar,
    mut to: *mut pg_wchar,
    mut len: c_int,
) -> c_int {
    let mut cnt: c_int = 0;

    while len > 0 && *from != 0 {
        *to = *from as pg_wchar;
        to = to.add(1);
        from = from.add(1);
        len -= 1;
        cnt += 1;
    }
    *to = 0;
    cnt
}

unsafe extern "C" fn pg_ascii_mblen(_s: *const c_uchar) -> c_int {
    1
}

unsafe extern "C" fn pg_ascii_dsplen(s: *const c_uchar) -> c_int {
    if *s == b'\0' {
        return 0;
    }
    if (*s as c_int) < 0x20 || *s as c_int == 0x7f {
        return -1;
    }

    1
}

/*
 * EUC
 */
unsafe fn pg_euc2wchar_with_len(
    mut from: *const c_uchar,
    mut to: *mut pg_wchar,
    mut len: c_int,
) -> c_int {
    let mut cnt: c_int = 0;

    while len > 0 && *from != 0 {
        if *from as c_int == SS2 {
            /* JIS X 0201 (so called "1 byte KANA") */
            MB2CHAR_NEED_AT_LEAST!(len, 2);
            from = from.add(1);
            *to = ((SS2 << 8) | *from as c_int) as pg_wchar;
            from = from.add(1);
            len -= 2;
        } else if *from as c_int == SS3 {
            /* JIS X 0212 KANJI */
            MB2CHAR_NEED_AT_LEAST!(len, 3);
            from = from.add(1);
            *to = ((SS3 << 16) | ((*from as c_int) << 8)) as pg_wchar;
            from = from.add(1);
            *to |= *from as c_int as pg_wchar;
            from = from.add(1);
            len -= 3;
        } else if IS_HIGHBIT_SET(*from as c_char) != 0 {
            /* JIS X 0208 KANJI */
            MB2CHAR_NEED_AT_LEAST!(len, 2);
            *to = ((*from as c_int) << 8) as pg_wchar;
            from = from.add(1);
            *to |= *from as c_int as pg_wchar;
            from = from.add(1);
            len -= 2;
        } else {
            /* must be ASCII */
            *to = *from as pg_wchar;
            from = from.add(1);
            len -= 1;
        }
        to = to.add(1);
        cnt += 1;
    }
    *to = 0;
    cnt
}

#[inline]
unsafe fn pg_euc_mblen(s: *const c_uchar) -> c_int {
    let len: c_int;

    if *s as c_int == SS2 {
        len = 2;
    } else if *s as c_int == SS3 {
        len = 3;
    } else if IS_HIGHBIT_SET(*s as c_char) != 0 {
        len = 2;
    } else {
        len = 1;
    }
    len
}

#[inline]
#[allow(clippy::if_same_then_else)] /* the C's if/else chain, branch by branch */
unsafe fn pg_euc_dsplen(s: *const c_uchar) -> c_int {
    let len: c_int;

    if *s as c_int == SS2 {
        len = 2;
    } else if *s as c_int == SS3 {
        len = 2;
    } else if IS_HIGHBIT_SET(*s as c_char) != 0 {
        len = 2;
    } else {
        len = pg_ascii_dsplen(s);
    }
    len
}

/*
 * EUC_JP
 */
unsafe extern "C" fn pg_eucjp2wchar_with_len(
    from: *const c_uchar,
    to: *mut pg_wchar,
    len: c_int,
) -> c_int {
    pg_euc2wchar_with_len(from, to, len)
}

unsafe extern "C" fn pg_eucjp_mblen(s: *const c_uchar) -> c_int {
    pg_euc_mblen(s)
}

#[allow(clippy::if_same_then_else)] /* the C's if/else chain, branch by branch */
unsafe extern "C" fn pg_eucjp_dsplen(s: *const c_uchar) -> c_int {
    let len: c_int;

    if *s as c_int == SS2 {
        len = 1;
    } else if *s as c_int == SS3 {
        len = 2;
    } else if IS_HIGHBIT_SET(*s as c_char) != 0 {
        len = 2;
    } else {
        len = pg_ascii_dsplen(s);
    }
    len
}

/*
 * EUC_KR
 */
unsafe extern "C" fn pg_euckr2wchar_with_len(
    from: *const c_uchar,
    to: *mut pg_wchar,
    len: c_int,
) -> c_int {
    pg_euc2wchar_with_len(from, to, len)
}

unsafe extern "C" fn pg_euckr_mblen(s: *const c_uchar) -> c_int {
    pg_euc_mblen(s)
}

unsafe extern "C" fn pg_euckr_dsplen(s: *const c_uchar) -> c_int {
    pg_euc_dsplen(s)
}

/*
 * EUC_CN
 *
 */
unsafe extern "C" fn pg_euccn2wchar_with_len(
    mut from: *const c_uchar,
    mut to: *mut pg_wchar,
    mut len: c_int,
) -> c_int {
    let mut cnt: c_int = 0;

    while len > 0 && *from != 0 {
        if *from as c_int == SS2 {
            /* code set 2 (unused?) */
            MB2CHAR_NEED_AT_LEAST!(len, 3);
            from = from.add(1);
            *to = ((SS2 << 16) | ((*from as c_int) << 8)) as pg_wchar;
            from = from.add(1);
            *to |= *from as c_int as pg_wchar;
            from = from.add(1);
            len -= 3;
        } else if *from as c_int == SS3 {
            /* code set 3 (unused ?) */
            MB2CHAR_NEED_AT_LEAST!(len, 3);
            from = from.add(1);
            *to = ((SS3 << 16) | ((*from as c_int) << 8)) as pg_wchar;
            from = from.add(1);
            *to |= *from as c_int as pg_wchar;
            from = from.add(1);
            len -= 3;
        } else if IS_HIGHBIT_SET(*from as c_char) != 0 {
            /* code set 1 */
            MB2CHAR_NEED_AT_LEAST!(len, 2);
            *to = ((*from as c_int) << 8) as pg_wchar;
            from = from.add(1);
            *to |= *from as c_int as pg_wchar;
            from = from.add(1);
            len -= 2;
        } else {
            *to = *from as pg_wchar;
            from = from.add(1);
            len -= 1;
        }
        to = to.add(1);
        cnt += 1;
    }
    *to = 0;
    cnt
}

/*
 * mbverifychar does not accept SS2 or SS3 (CS2 and CS3 are not defined for
 * EUC_CN), but mb2wchar_with_len does.  Tell a coherent story for code that
 * relies on agreement between mb2wchar_with_len and mblen.  Invalid text
 * datums (e.g. from shared catalogs) reach this.
 */
#[allow(clippy::if_same_then_else)] /* the C's if/else chain, branch by branch */
unsafe extern "C" fn pg_euccn_mblen(s: *const c_uchar) -> c_int {
    let len: c_int;

    if *s as c_int == SS2 {
        len = 3;
    } else if *s as c_int == SS3 {
        len = 3;
    } else if IS_HIGHBIT_SET(*s as c_char) != 0 {
        len = 2;
    } else {
        len = 1;
    }
    len
}

unsafe extern "C" fn pg_euccn_dsplen(s: *const c_uchar) -> c_int {
    let len: c_int;

    if IS_HIGHBIT_SET(*s as c_char) != 0 {
        len = 2;
    } else {
        len = pg_ascii_dsplen(s);
    }
    len
}

/*
 * EUC_TW
 *
 */
unsafe extern "C" fn pg_euctw2wchar_with_len(
    mut from: *const c_uchar,
    mut to: *mut pg_wchar,
    mut len: c_int,
) -> c_int {
    let mut cnt: c_int = 0;

    while len > 0 && *from != 0 {
        if *from as c_int == SS2 {
            /* code set 2 */
            MB2CHAR_NEED_AT_LEAST!(len, 4);
            from = from.add(1);
            *to = ((SS2 as uint32) << 24) | ((*from as c_int) << 16) as uint32;
            from = from.add(1);
            *to |= ((*from as c_int) << 8) as pg_wchar;
            from = from.add(1);
            *to |= *from as c_int as pg_wchar;
            from = from.add(1);
            len -= 4;
        } else if *from as c_int == SS3 {
            /* code set 3 (unused?) */
            MB2CHAR_NEED_AT_LEAST!(len, 3);
            from = from.add(1);
            *to = ((SS3 << 16) | ((*from as c_int) << 8)) as pg_wchar;
            from = from.add(1);
            *to |= *from as c_int as pg_wchar;
            from = from.add(1);
            len -= 3;
        } else if IS_HIGHBIT_SET(*from as c_char) != 0 {
            /* code set 2 */
            MB2CHAR_NEED_AT_LEAST!(len, 2);
            *to = ((*from as c_int) << 8) as pg_wchar;
            from = from.add(1);
            *to |= *from as c_int as pg_wchar;
            from = from.add(1);
            len -= 2;
        } else {
            *to = *from as pg_wchar;
            from = from.add(1);
            len -= 1;
        }
        to = to.add(1);
        cnt += 1;
    }
    *to = 0;
    cnt
}

unsafe extern "C" fn pg_euctw_mblen(s: *const c_uchar) -> c_int {
    let len: c_int;

    if *s as c_int == SS2 {
        len = 4;
    } else if *s as c_int == SS3 {
        len = 3;
    } else if IS_HIGHBIT_SET(*s as c_char) != 0 {
        len = 2;
    } else {
        len = 1;
    }
    len
}

#[allow(clippy::if_same_then_else)] /* the C's if/else chain, branch by branch */
unsafe extern "C" fn pg_euctw_dsplen(s: *const c_uchar) -> c_int {
    let len: c_int;

    if *s as c_int == SS2 {
        len = 2;
    } else if *s as c_int == SS3 {
        len = 2;
    } else if IS_HIGHBIT_SET(*s as c_char) != 0 {
        len = 2;
    } else {
        len = pg_ascii_dsplen(s);
    }
    len
}

/*
 * Convert pg_wchar to EUC_* encoding.
 * caller must allocate enough space for "to", including a trailing zero!
 * len: length of from.
 * "from" not necessarily null terminated.
 */
unsafe extern "C" fn pg_wchar2euc_with_len(
    mut from: *const pg_wchar,
    mut to: *mut c_uchar,
    mut len: c_int,
) -> c_int {
    let mut cnt: c_int = 0;

    while len > 0 && *from != 0 {
        let mut c: c_uchar;

        /* if ((c = (*from >> 24))): the assignment keeps the low byte */
        c = (*from >> 24) as c_uchar;
        if c != 0 {
            *to = c;
            to = to.add(1);
            *to = ((*from >> 16) & 0xff) as c_uchar;
            to = to.add(1);
            *to = ((*from >> 8) & 0xff) as c_uchar;
            to = to.add(1);
            *to = (*from & 0xff) as c_uchar;
            to = to.add(1);
            cnt += 4;
        } else {
            c = (*from >> 16) as c_uchar;
            if c != 0 {
                *to = c;
                to = to.add(1);
                *to = ((*from >> 8) & 0xff) as c_uchar;
                to = to.add(1);
                *to = (*from & 0xff) as c_uchar;
                to = to.add(1);
                cnt += 3;
            } else {
                c = (*from >> 8) as c_uchar;
                if c != 0 {
                    *to = c;
                    to = to.add(1);
                    *to = (*from & 0xff) as c_uchar;
                    to = to.add(1);
                    cnt += 2;
                } else {
                    *to = *from as c_uchar;
                    to = to.add(1);
                    cnt += 1;
                }
            }
        }
        from = from.add(1);
        len -= 1;
    }
    *to = 0;
    cnt
}

/*
 * JOHAB
 */
unsafe extern "C" fn pg_johab_mblen(s: *const c_uchar) -> c_int {
    pg_euc_mblen(s)
}

unsafe extern "C" fn pg_johab_dsplen(s: *const c_uchar) -> c_int {
    pg_euc_dsplen(s)
}

/*
 * convert UTF8 string to pg_wchar (UCS-4)
 * caller must allocate enough space for "to", including a trailing zero!
 * len: length of from.
 * "from" not necessarily null terminated.
 */
unsafe extern "C" fn pg_utf2wchar_with_len(
    mut from: *const c_uchar,
    mut to: *mut pg_wchar,
    mut len: c_int,
) -> c_int {
    let mut cnt: c_int = 0;
    let mut c1: uint32;
    let mut c2: uint32;
    let mut c3: uint32;
    let mut c4: uint32;

    while len > 0 && *from != 0 {
        if (*from as c_int & 0x80) == 0 {
            /*
             * PERF: 19.0 converts one byte per iteration here.  A byte below
             * 0x80 and not NUL is a character of its own whose code is the
             * byte; this converts the whole run of such bytes (at least this
             * one) at once, with the same result.  The run ends before a NUL,
             * where the loop's test stops as before.
             */
            let n: usize = pg_ascii_nonzero_prefix_len(from as *const c_char, len as usize);
            let mut i: usize = 0;
            while i < n {
                *to.add(i) = *from.add(i) as pg_wchar;
                i += 1;
            }
            from = from.add(n);
            to = to.add(n);
            len -= n as c_int;
            cnt += n as c_int;
            continue;
        } else if (*from as c_int & 0xe0) == 0xc0 {
            MB2CHAR_NEED_AT_LEAST!(len, 2);
            c1 = (*from as c_int & 0x1f) as uint32;
            from = from.add(1);
            c2 = (*from as c_int & 0x3f) as uint32;
            from = from.add(1);
            *to = (c1 << 6) | c2;
            len -= 2;
        } else if (*from as c_int & 0xf0) == 0xe0 {
            MB2CHAR_NEED_AT_LEAST!(len, 3);
            c1 = (*from as c_int & 0x0f) as uint32;
            from = from.add(1);
            c2 = (*from as c_int & 0x3f) as uint32;
            from = from.add(1);
            c3 = (*from as c_int & 0x3f) as uint32;
            from = from.add(1);
            *to = (c1 << 12) | (c2 << 6) | c3;
            len -= 3;
        } else if (*from as c_int & 0xf8) == 0xf0 {
            MB2CHAR_NEED_AT_LEAST!(len, 4);
            c1 = (*from as c_int & 0x07) as uint32;
            from = from.add(1);
            c2 = (*from as c_int & 0x3f) as uint32;
            from = from.add(1);
            c3 = (*from as c_int & 0x3f) as uint32;
            from = from.add(1);
            c4 = (*from as c_int & 0x3f) as uint32;
            from = from.add(1);
            *to = (c1 << 18) | (c2 << 12) | (c3 << 6) | c4;
            len -= 4;
        } else {
            /* treat a bogus char as length 1; not ours to raise error */
            *to = *from as pg_wchar;
            from = from.add(1);
            len -= 1;
        }
        to = to.add(1);
        cnt += 1;
    }
    *to = 0;
    cnt
}

/*
 * Trivial conversion from pg_wchar to UTF-8.
 * caller should allocate enough space for "to"
 * len: length of from.
 * "from" not necessarily null terminated.
 */
unsafe extern "C" fn pg_wchar2utf_with_len(
    mut from: *const pg_wchar,
    mut to: *mut c_uchar,
    mut len: c_int,
) -> c_int {
    let mut cnt: c_int = 0;

    while len > 0 && *from != 0 {
        let char_len: c_int;

        unicode_to_utf8(*from, to);
        char_len = pg_utf_mblen_private(to);
        cnt += char_len;
        to = to.offset(char_len as isize);
        from = from.add(1);
        len -= 1;
    }
    *to = 0;
    cnt
}

/*
 * Return the byte length of a UTF8 character pointed to by s
 *
 * Note: in the current implementation we do not support UTF8 sequences
 * of more than 4 bytes; hence do NOT return a value larger than 4.
 * We return "1" for any leading byte that is either flat-out illegal or
 * indicates a length larger than we support.
 *
 * pg_utf2wchar_with_len(), utf8_to_unicode(), pg_utf8_islegal(), and perhaps
 * other places would need to be fixed to change this.
 */
/* pg_utf_mblen in the C, which the header renames (see the top of the file) */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_utf_mblen_private(s: *const c_uchar) -> c_int {
    let len: c_int;

    if (*s as c_int & 0x80) == 0 {
        len = 1;
    } else if (*s as c_int & 0xe0) == 0xc0 {
        len = 2;
    } else if (*s as c_int & 0xf0) == 0xe0 {
        len = 3;
    } else if (*s as c_int & 0xf8) == 0xf0 {
        len = 4;
    } else {
        #[cfg(NOT_USED)]
        {
            if (*s as c_int & 0xfc) == 0xf8 {
                len = 5;
            } else if (*s as c_int & 0xfe) == 0xfc {
                len = 6;
            } else {
                len = 1;
            }
        }
        #[cfg(not(NOT_USED))]
        {
            len = 1;
        }
    }
    len
}

/*
 * This is an implementation of wcwidth() and wcswidth() as defined in
 * "The Single UNIX Specification, Version 2, The Open Group, 1997"
 * <http://www.unix.org/online.html>
 *
 * Markus Kuhn -- 2001-09-08 -- public domain
 *
 * customised for PostgreSQL
 *
 * original available at : http://www.cl.cam.ac.uk/~mgk25/ucs/wcwidth.c
 */

#[repr(C)]
struct mbinterval {
    first: c_uint,
    last: c_uint,
}

/* auxiliary function for binary search in interval table */
unsafe fn mbbisearch(ucs: pg_wchar, table: *const mbinterval, mut max: c_int) -> c_int {
    let mut min: c_int = 0;
    let mut mid: c_int;

    if ucs < (*table.add(0)).first || ucs > (*table.offset(max as isize)).last {
        return 0;
    }
    while max >= min {
        mid = (min + max) / 2;
        if ucs > (*table.offset(mid as isize)).last {
            min = mid + 1;
        } else if ucs < (*table.offset(mid as isize)).first {
            max = mid - 1;
        } else {
            return 1;
        }
    }

    0
}

/*
 * The following functions define the column width of an ISO 10646
 * character as follows:
 *
 *	  - The null character (U+0000) has a column width of 0.
 *
 *	  - Other C0/C1 control characters and DEL will lead to a return
 *		value of -1.
 *
 *	  - Non-spacing and enclosing combining characters (general
 *		category code Mn, Me or Cf in the Unicode database) have a
 *		column width of 0.
 *
 *	  - Spacing characters in the East Asian Wide (W) or East Asian
 *		FullWidth (F) category as defined in Unicode Technical
 *		Report #11 have a column width of 2.
 *
 *	  - All remaining characters (including all printable
 *		ISO 8859-1 and WGL4 characters, Unicode control characters,
 *		etc.) have a column width of 1.
 *
 * This implementation assumes that wchar_t characters are encoded
 * in ISO 10646.
 */

/*
 * The C includes the two tables inside ucs_wcwidth(), so that they are
 * static to it:
 *
 * #include "common/unicode_nonspacing_table.h"
 * #include "common/unicode_east_asian_fw_table.h"
 *
 * Here they are the checked-in headers translated by src/common/build.rs
 * (src/common/unicode/mbinterval_to_rust.rs), included at file level just
 * before the function, since include! cannot produce items in statement
 * position.  Nothing else in the file uses the names `nonspacing` and
 * `east_asian_fw`.
 */
include!(concat!(env!("OUT_DIR"), "/unicode_nonspacing_table.rs"));
include!(concat!(env!("OUT_DIR"), "/unicode_east_asian_fw_table.rs"));

unsafe fn ucs_wcwidth(ucs: pg_wchar) -> c_int {
    /* test for 8-bit control characters */
    if ucs == 0 {
        return 0;
    }

    if ucs < 0x20 || (ucs >= 0x7f && ucs < 0xa0) || ucs > 0x0010ffff {
        return -1;
    }

    /*
     * binary search in table of non-spacing characters
     *
     * XXX: In the official Unicode sources, it is possible for a character to
     * be described as both non-spacing and wide at the same time. As of
     * Unicode 13.0, treating the non-spacing property as the determining
     * factor for display width leads to the correct behavior, so do that
     * search first.
     */
    if mbbisearch(
        ucs,
        nonspacing.as_ptr(),
        (size_of_val(&nonspacing) / size_of::<mbinterval>() - 1) as c_int,
    ) != 0
    {
        return 0;
    }

    /* binary search in table of wide characters */
    if mbbisearch(
        ucs,
        east_asian_fw.as_ptr(),
        (size_of_val(&east_asian_fw) / size_of::<mbinterval>() - 1) as c_int,
    ) != 0
    {
        return 2;
    }

    1
}

unsafe extern "C" fn pg_utf_dsplen(s: *const c_uchar) -> c_int {
    ucs_wcwidth(utf8_to_unicode(s))
}

/*
 * ISO8859-1
 */
unsafe extern "C" fn pg_latin12wchar_with_len(
    mut from: *const c_uchar,
    mut to: *mut pg_wchar,
    mut len: c_int,
) -> c_int {
    let mut cnt: c_int = 0;

    while len > 0 && *from != 0 {
        *to = *from as pg_wchar;
        to = to.add(1);
        from = from.add(1);
        len -= 1;
        cnt += 1;
    }
    *to = 0;
    cnt
}

/*
 * Trivial conversion from pg_wchar to single byte encoding. Just ignores
 * high bits.
 * caller should allocate enough space for "to"
 * len: length of from.
 * "from" not necessarily null terminated.
 */
unsafe extern "C" fn pg_wchar2single_with_len(
    mut from: *const pg_wchar,
    mut to: *mut c_uchar,
    mut len: c_int,
) -> c_int {
    let mut cnt: c_int = 0;

    while len > 0 && *from != 0 {
        *to = *from as c_uchar;
        to = to.add(1);
        from = from.add(1);
        len -= 1;
        cnt += 1;
    }
    *to = 0;
    cnt
}

unsafe extern "C" fn pg_latin1_mblen(_s: *const c_uchar) -> c_int {
    1
}

unsafe extern "C" fn pg_latin1_dsplen(s: *const c_uchar) -> c_int {
    pg_ascii_dsplen(s)
}

/*
 * SJIS
 */
unsafe extern "C" fn pg_sjis_mblen(s: *const c_uchar) -> c_int {
    let len: c_int;

    if *s as c_int >= 0xa1 && *s as c_int <= 0xdf {
        len = 1; /* 1 byte kana? */
    } else if IS_HIGHBIT_SET(*s as c_char) != 0 {
        len = 2; /* kanji? */
    } else {
        len = 1; /* should be ASCII */
    }
    len
}

unsafe extern "C" fn pg_sjis_dsplen(s: *const c_uchar) -> c_int {
    let len: c_int;

    if *s as c_int >= 0xa1 && *s as c_int <= 0xdf {
        len = 1; /* 1 byte kana? */
    } else if IS_HIGHBIT_SET(*s as c_char) != 0 {
        len = 2; /* kanji? */
    } else {
        len = pg_ascii_dsplen(s); /* should be ASCII */
    }
    len
}

/*
 * Big5
 */
unsafe extern "C" fn pg_big5_mblen(s: *const c_uchar) -> c_int {
    let len: c_int;

    if IS_HIGHBIT_SET(*s as c_char) != 0 {
        len = 2; /* kanji? */
    } else {
        len = 1; /* should be ASCII */
    }
    len
}

unsafe extern "C" fn pg_big5_dsplen(s: *const c_uchar) -> c_int {
    let len: c_int;

    if IS_HIGHBIT_SET(*s as c_char) != 0 {
        len = 2; /* kanji? */
    } else {
        len = pg_ascii_dsplen(s); /* should be ASCII */
    }
    len
}

/*
 * GBK
 */
unsafe extern "C" fn pg_gbk_mblen(s: *const c_uchar) -> c_int {
    let len: c_int;

    if IS_HIGHBIT_SET(*s as c_char) != 0 {
        len = 2; /* kanji? */
    } else {
        len = 1; /* should be ASCII */
    }
    len
}

unsafe extern "C" fn pg_gbk_dsplen(s: *const c_uchar) -> c_int {
    let len: c_int;

    if IS_HIGHBIT_SET(*s as c_char) != 0 {
        len = 2; /* kanji? */
    } else {
        len = pg_ascii_dsplen(s); /* should be ASCII */
    }
    len
}

/*
 * UHC
 */
unsafe extern "C" fn pg_uhc_mblen(s: *const c_uchar) -> c_int {
    let len: c_int;

    if IS_HIGHBIT_SET(*s as c_char) != 0 {
        len = 2; /* 2byte? */
    } else {
        len = 1; /* should be ASCII */
    }
    len
}

unsafe extern "C" fn pg_uhc_dsplen(s: *const c_uchar) -> c_int {
    let len: c_int;

    if IS_HIGHBIT_SET(*s as c_char) != 0 {
        len = 2; /* 2byte? */
    } else {
        len = pg_ascii_dsplen(s); /* should be ASCII */
    }
    len
}

/*
 * GB18030
 *	Added by Bill Huang <bhuang@redhat.com>,<bill_huanghb@ybb.ne.jp>
 */

/*
 * Unlike all other mblen() functions, this also looks at the second byte of
 * the input.  However, if you only pass the first byte of a multi-byte
 * string, and \0 as the second byte, this still works in a predictable way:
 * a 4-byte character will be reported as two 2-byte characters.  That's
 * enough for all current uses, as a client-only encoding.  It works that
 * way, because in any valid 4-byte GB18030-encoded character, the third and
 * fourth byte look like a 2-byte encoded character, when looked at
 * separately.
 */
unsafe extern "C" fn pg_gb18030_mblen(s: *const c_uchar) -> c_int {
    let len: c_int;

    if IS_HIGHBIT_SET(*s as c_char) == 0 {
        len = 1; /* ASCII */
    } else if *s.add(1) as c_int >= 0x30 && *s.add(1) as c_int <= 0x39 {
        len = 4;
    } else {
        len = 2;
    }
    len
}

unsafe extern "C" fn pg_gb18030_dsplen(s: *const c_uchar) -> c_int {
    let len: c_int;

    if IS_HIGHBIT_SET(*s as c_char) != 0 {
        len = 2;
    } else {
        len = pg_ascii_dsplen(s); /* ASCII */
    }
    len
}

/*
 *-------------------------------------------------------------------
 * multibyte sequence validators
 *
 * The verifychar functions accept "s", a pointer to the first byte of a
 * string, and "len", the remaining length of the string.  If there is a
 * validly encoded character beginning at *s, return its length in bytes;
 * else return -1.
 *
 * The verifystr functions also accept "s", a pointer to a string and "len",
 * the length of the string.  They verify the whole string, and return the
 * number of input bytes (<= len) that are valid.  In other words, if the
 * whole string is valid, verifystr returns "len", otherwise it returns the
 * byte offset of the first invalid character.  The verifystr functions must
 * test for and reject zeroes in the input.
 *
 * The verifychar functions can assume that len > 0 and that *s != '\0', but
 * they must test for and reject zeroes in any additional bytes of a
 * multibyte character.  Note that this definition allows the function for a
 * single-byte encoding to be just "return 1".
 *-------------------------------------------------------------------
 */
unsafe extern "C" fn pg_ascii_verifychar(_s: *const c_uchar, _len: c_int) -> c_int {
    1
}

unsafe extern "C" fn pg_ascii_verifystr(s: *const c_uchar, len: c_int) -> c_int {
    /* memchr()'s size_t argument is the int len, converted */
    let nullpos: *const c_uchar = memchr(s.cast(), 0, len as usize) as *const c_uchar;

    if nullpos.is_null() {
        len
    } else {
        nullpos.offset_from(s) as c_int
    }
}

/* #define IS_EUC_RANGE_VALID(c)	((c) >= 0xa1 && (c) <= 0xfe) */
#[inline(always)]
fn IS_EUC_RANGE_VALID(c: c_uchar) -> bool {
    c as c_int >= 0xa1 && c as c_int <= 0xfe
}

unsafe extern "C" fn pg_eucjp_verifychar(mut s: *const c_uchar, len: c_int) -> c_int {
    let l: c_int;
    let c1: c_uchar;
    let mut c2: c_uchar;

    c1 = *s;
    s = s.add(1);

    match c1 as c_int {
        SS2 => {
            /* JIS X 0201 */
            l = 2;
            if l > len {
                return -1;
            }
            c2 = *s;
            s = s.add(1);
            if (c2 as c_int) < 0xa1 || c2 as c_int > 0xdf {
                return -1;
            }
        }

        SS3 => {
            /* JIS X 0212 */
            l = 3;
            if l > len {
                return -1;
            }
            c2 = *s;
            s = s.add(1);
            if !IS_EUC_RANGE_VALID(c2) {
                return -1;
            }
            c2 = *s;
            s = s.add(1);
            if !IS_EUC_RANGE_VALID(c2) {
                return -1;
            }
        }

        _ => {
            if IS_HIGHBIT_SET(c1 as c_char) != 0 {
                /* JIS X 0208? */
                l = 2;
                if l > len {
                    return -1;
                }
                if !IS_EUC_RANGE_VALID(c1) {
                    return -1;
                }
                c2 = *s;
                s = s.add(1);
                if !IS_EUC_RANGE_VALID(c2) {
                    return -1;
                }
            } else {
                /* must be ASCII */
                l = 1;
            }
        }
    }
    let _ = s; /* the C's last s++ is not read again */

    l
}

unsafe extern "C" fn pg_eucjp_verifystr(mut s: *const c_uchar, mut len: c_int) -> c_int {
    let start: *const c_uchar = s;

    while len > 0 {
        let l: c_int;

        /* fast path for ASCII-subset characters */
        if IS_HIGHBIT_SET(*s as c_char) == 0 {
            if *s == b'\0' {
                break;
            }
            l = 1;
        } else {
            l = pg_eucjp_verifychar(s, len);
            if l == -1 {
                break;
            }
        }
        s = s.offset(l as isize);
        len -= l;
    }

    s.offset_from(start) as c_int
}

unsafe extern "C" fn pg_euckr_verifychar(mut s: *const c_uchar, len: c_int) -> c_int {
    let l: c_int;
    let c1: c_uchar;
    let c2: c_uchar;

    c1 = *s;
    s = s.add(1);

    if IS_HIGHBIT_SET(c1 as c_char) != 0 {
        l = 2;
        if l > len {
            return -1;
        }
        if !IS_EUC_RANGE_VALID(c1) {
            return -1;
        }
        c2 = *s; /* c2 = *s++: s is not read again */
        if !IS_EUC_RANGE_VALID(c2) {
            return -1;
        }
    } else {
        /* must be ASCII */
        l = 1;
    }

    l
}

unsafe extern "C" fn pg_euckr_verifystr(mut s: *const c_uchar, mut len: c_int) -> c_int {
    let start: *const c_uchar = s;

    while len > 0 {
        let l: c_int;

        /* fast path for ASCII-subset characters */
        if IS_HIGHBIT_SET(*s as c_char) == 0 {
            if *s == b'\0' {
                break;
            }
            l = 1;
        } else {
            l = pg_euckr_verifychar(s, len);
            if l == -1 {
                break;
            }
        }
        s = s.offset(l as isize);
        len -= l;
    }

    s.offset_from(start) as c_int
}

/* EUC-CN byte sequences are exactly same as EUC-KR */
/* #define pg_euccn_verifychar	pg_euckr_verifychar */
use self::pg_euckr_verifychar as pg_euccn_verifychar;
/* #define pg_euccn_verifystr	pg_euckr_verifystr */
use self::pg_euckr_verifystr as pg_euccn_verifystr;

unsafe extern "C" fn pg_euctw_verifychar(mut s: *const c_uchar, len: c_int) -> c_int {
    let l: c_int;
    let c1: c_uchar;
    let mut c2: c_uchar;

    c1 = *s;
    s = s.add(1);

    match c1 as c_int {
        SS2 => {
            /* CNS 11643 Plane 1-7 */
            l = 4;
            if l > len {
                return -1;
            }
            c2 = *s;
            s = s.add(1);
            if (c2 as c_int) < 0xa1 || c2 as c_int > 0xa7 {
                return -1;
            }
            c2 = *s;
            s = s.add(1);
            if !IS_EUC_RANGE_VALID(c2) {
                return -1;
            }
            c2 = *s;
            s = s.add(1);
            if !IS_EUC_RANGE_VALID(c2) {
                return -1;
            }
        }

        SS3 => {
            /* unused */
            return -1;
        }

        _ => {
            if IS_HIGHBIT_SET(c1 as c_char) != 0 {
                /* CNS 11643 Plane 1 */
                l = 2;
                if l > len {
                    return -1;
                }
                /* no further range check on c1? */
                c2 = *s;
                s = s.add(1);
                if !IS_EUC_RANGE_VALID(c2) {
                    return -1;
                }
            } else {
                /* must be ASCII */
                l = 1;
            }
        }
    }
    let _ = s; /* the C's last s++ is not read again */
    l
}

unsafe extern "C" fn pg_euctw_verifystr(mut s: *const c_uchar, mut len: c_int) -> c_int {
    let start: *const c_uchar = s;

    while len > 0 {
        let l: c_int;

        /* fast path for ASCII-subset characters */
        if IS_HIGHBIT_SET(*s as c_char) == 0 {
            if *s == b'\0' {
                break;
            }
            l = 1;
        } else {
            l = pg_euctw_verifychar(s, len);
            if l == -1 {
                break;
            }
        }
        s = s.offset(l as isize);
        len -= l;
    }

    s.offset_from(start) as c_int
}

unsafe extern "C" fn pg_johab_verifychar(mut s: *const c_uchar, len: c_int) -> c_int {
    let mut l: c_int;
    let mbl: c_int;
    let mut c: c_uchar;

    mbl = pg_johab_mblen(s);
    l = mbl;

    if len < l {
        return -1;
    }

    if IS_HIGHBIT_SET(*s as c_char) == 0 {
        return mbl;
    }

    loop {
        l -= 1;
        if l <= 0 {
            break;
        }
        s = s.add(1);
        c = *s;
        if !IS_EUC_RANGE_VALID(c) {
            return -1;
        }
    }
    mbl
}

unsafe extern "C" fn pg_johab_verifystr(mut s: *const c_uchar, mut len: c_int) -> c_int {
    let start: *const c_uchar = s;

    while len > 0 {
        let l: c_int;

        /* fast path for ASCII-subset characters */
        if IS_HIGHBIT_SET(*s as c_char) == 0 {
            if *s == b'\0' {
                break;
            }
            l = 1;
        } else {
            l = pg_johab_verifychar(s, len);
            if l == -1 {
                break;
            }
        }
        s = s.offset(l as isize);
        len -= l;
    }

    s.offset_from(start) as c_int
}

unsafe extern "C" fn pg_latin1_verifychar(_s: *const c_uchar, _len: c_int) -> c_int {
    1
}

unsafe extern "C" fn pg_latin1_verifystr(s: *const c_uchar, len: c_int) -> c_int {
    /* memchr()'s size_t argument is the int len, converted */
    let nullpos: *const c_uchar = memchr(s.cast(), 0, len as usize) as *const c_uchar;

    if nullpos.is_null() {
        len
    } else {
        nullpos.offset_from(s) as c_int
    }
}

unsafe extern "C" fn pg_sjis_verifychar(mut s: *const c_uchar, len: c_int) -> c_int {
    let l: c_int;
    let mbl: c_int;
    let c1: c_uchar;
    let c2: c_uchar;

    mbl = pg_sjis_mblen(s);
    l = mbl;

    if len < l {
        return -1;
    }

    if l == 1 {
        /* pg_sjis_mblen already verified it */
        return mbl;
    }

    c1 = *s;
    s = s.add(1);
    c2 = *s;
    if !ISSJISHEAD(c1) || !ISSJISTAIL(c2) {
        return -1;
    }
    mbl
}

unsafe extern "C" fn pg_sjis_verifystr(mut s: *const c_uchar, mut len: c_int) -> c_int {
    let start: *const c_uchar = s;

    while len > 0 {
        let l: c_int;

        /* fast path for ASCII-subset characters */
        if IS_HIGHBIT_SET(*s as c_char) == 0 {
            if *s == b'\0' {
                break;
            }
            l = 1;
        } else {
            l = pg_sjis_verifychar(s, len);
            if l == -1 {
                break;
            }
        }
        s = s.offset(l as isize);
        len -= l;
    }

    s.offset_from(start) as c_int
}

unsafe extern "C" fn pg_big5_verifychar(mut s: *const c_uchar, len: c_int) -> c_int {
    let mut l: c_int;
    let mbl: c_int;

    mbl = pg_big5_mblen(s);
    l = mbl;

    if len < l {
        return -1;
    }

    if l == 2
        && *s.add(0) as c_int == NONUTF8_INVALID_BYTE0
        && *s.add(1) as c_int == NONUTF8_INVALID_BYTE1
    {
        return -1;
    }

    loop {
        l -= 1;
        if l <= 0 {
            break;
        }
        s = s.add(1);
        if *s == b'\0' {
            return -1;
        }
    }

    mbl
}

unsafe extern "C" fn pg_big5_verifystr(mut s: *const c_uchar, mut len: c_int) -> c_int {
    let start: *const c_uchar = s;

    while len > 0 {
        let l: c_int;

        /* fast path for ASCII-subset characters */
        if IS_HIGHBIT_SET(*s as c_char) == 0 {
            if *s == b'\0' {
                break;
            }
            l = 1;
        } else {
            l = pg_big5_verifychar(s, len);
            if l == -1 {
                break;
            }
        }
        s = s.offset(l as isize);
        len -= l;
    }

    s.offset_from(start) as c_int
}

unsafe extern "C" fn pg_gbk_verifychar(mut s: *const c_uchar, len: c_int) -> c_int {
    let mut l: c_int;
    let mbl: c_int;

    mbl = pg_gbk_mblen(s);
    l = mbl;

    if len < l {
        return -1;
    }

    if l == 2
        && *s.add(0) as c_int == NONUTF8_INVALID_BYTE0
        && *s.add(1) as c_int == NONUTF8_INVALID_BYTE1
    {
        return -1;
    }

    loop {
        l -= 1;
        if l <= 0 {
            break;
        }
        s = s.add(1);
        if *s == b'\0' {
            return -1;
        }
    }

    mbl
}

unsafe extern "C" fn pg_gbk_verifystr(mut s: *const c_uchar, mut len: c_int) -> c_int {
    let start: *const c_uchar = s;

    while len > 0 {
        let l: c_int;

        /* fast path for ASCII-subset characters */
        if IS_HIGHBIT_SET(*s as c_char) == 0 {
            if *s == b'\0' {
                break;
            }
            l = 1;
        } else {
            l = pg_gbk_verifychar(s, len);
            if l == -1 {
                break;
            }
        }
        s = s.offset(l as isize);
        len -= l;
    }

    s.offset_from(start) as c_int
}

unsafe extern "C" fn pg_uhc_verifychar(mut s: *const c_uchar, len: c_int) -> c_int {
    let mut l: c_int;
    let mbl: c_int;

    mbl = pg_uhc_mblen(s);
    l = mbl;

    if len < l {
        return -1;
    }

    if l == 2
        && *s.add(0) as c_int == NONUTF8_INVALID_BYTE0
        && *s.add(1) as c_int == NONUTF8_INVALID_BYTE1
    {
        return -1;
    }

    loop {
        l -= 1;
        if l <= 0 {
            break;
        }
        s = s.add(1);
        if *s == b'\0' {
            return -1;
        }
    }

    mbl
}

unsafe extern "C" fn pg_uhc_verifystr(mut s: *const c_uchar, mut len: c_int) -> c_int {
    let start: *const c_uchar = s;

    while len > 0 {
        let l: c_int;

        /* fast path for ASCII-subset characters */
        if IS_HIGHBIT_SET(*s as c_char) == 0 {
            if *s == b'\0' {
                break;
            }
            l = 1;
        } else {
            l = pg_uhc_verifychar(s, len);
            if l == -1 {
                break;
            }
        }
        s = s.offset(l as isize);
        len -= l;
    }

    s.offset_from(start) as c_int
}

unsafe extern "C" fn pg_gb18030_verifychar(s: *const c_uchar, len: c_int) -> c_int {
    let l: c_int;

    if IS_HIGHBIT_SET(*s as c_char) == 0 {
        l = 1; /* ASCII */
    } else if len >= 4 && *s.add(1) as c_int >= 0x30 && *s.add(1) as c_int <= 0x39 {
        /* Should be 4-byte, validate remaining bytes */
        if *s as c_int >= 0x81
            && *s as c_int <= 0xfe
            && *s.add(2) as c_int >= 0x81
            && *s.add(2) as c_int <= 0xfe
            && *s.add(3) as c_int >= 0x30
            && *s.add(3) as c_int <= 0x39
        {
            l = 4;
        } else {
            l = -1;
        }
    } else if len >= 2 && *s as c_int >= 0x81 && *s as c_int <= 0xfe {
        /* Should be 2-byte, validate */
        if (*s.add(1) as c_int >= 0x40 && *s.add(1) as c_int <= 0x7e)
            || (*s.add(1) as c_int >= 0x80 && *s.add(1) as c_int <= 0xfe)
        {
            l = 2;
        } else {
            l = -1;
        }
    } else {
        l = -1;
    }
    l
}

unsafe extern "C" fn pg_gb18030_verifystr(mut s: *const c_uchar, mut len: c_int) -> c_int {
    let start: *const c_uchar = s;

    while len > 0 {
        let l: c_int;

        /* fast path for ASCII-subset characters */
        if IS_HIGHBIT_SET(*s as c_char) == 0 {
            if *s == b'\0' {
                break;
            }
            l = 1;
        } else {
            l = pg_gb18030_verifychar(s, len);
            if l == -1 {
                break;
            }
        }
        s = s.offset(l as isize);
        len -= l;
    }

    s.offset_from(start) as c_int
}

unsafe extern "C" fn pg_utf8_verifychar(s: *const c_uchar, len: c_int) -> c_int {
    let l: c_int;

    if (*s as c_int & 0x80) == 0 {
        if *s == b'\0' {
            return -1;
        }
        return 1;
    } else if (*s as c_int & 0xe0) == 0xc0 {
        l = 2;
    } else if (*s as c_int & 0xf0) == 0xe0 {
        l = 3;
    } else if (*s as c_int & 0xf8) == 0xf0 {
        l = 4;
    } else {
        l = 1;
    }

    if l > len {
        return -1;
    }

    if !pg_utf8_islegal(s, l) {
        return -1;
    }

    l
}

/*
 * The fast path of the UTF-8 verifier uses a deterministic finite automaton
 * (DFA) for multibyte characters. In a traditional table-driven DFA, the
 * input byte and current state are used to compute an index into an array of
 * state transitions. Since the address of the next transition is dependent
 * on this computation, there is latency in executing the load instruction,
 * and the CPU is not kept busy.
 *
 * Instead, we use a "shift-based" DFA as described by Per Vognsen:
 *
 * https://gist.github.com/pervognsen/218ea17743e1442e59bb60d29b1aa725
 *
 * In a shift-based DFA, the input byte is an index into array of integers
 * whose bit pattern encodes the state transitions. To compute the next
 * state, we simply right-shift the integer by the current state and apply a
 * mask. In this scheme, the address of the transition only depends on the
 * input byte, so there is better pipelining.
 *
 * The naming convention for states and transitions was adopted from a UTF-8
 * to UTF-16/32 transcoder, whose table is reproduced below:
 *
 * https://github.com/BobSteagall/utf_utils/blob/6b7a465265de2f5fa6133d653df0c9bdd73bbcf8/src/utf_utils.cpp
 *
 * ILL  ASC  CR1  CR2  CR3  L2A  L3A  L3B  L3C  L4A  L4B  L4C CLASS / STATE
 * ==========================================================================
 * err, END, err, err, err, CS1, P3A, CS2, P3B, P4A, CS3, P4B,      | BGN/END
 * err, err, err, err, err, err, err, err, err, err, err, err,      | ERR
 *                                                                  |
 * err, err, END, END, END, err, err, err, err, err, err, err,      | CS1
 * err, err, CS1, CS1, CS1, err, err, err, err, err, err, err,      | CS2
 * err, err, CS2, CS2, CS2, err, err, err, err, err, err, err,      | CS3
 *                                                                  |
 * err, err, err, err, CS1, err, err, err, err, err, err, err,      | P3A
 * err, err, CS1, CS1, err, err, err, err, err, err, err, err,      | P3B
 *                                                                  |
 * err, err, err, CS2, CS2, err, err, err, err, err, err, err,      | P4A
 * err, err, CS2, err, err, err, err, err, err, err, err, err,      | P4B
 *
 * In the most straightforward implementation, a shift-based DFA for UTF-8
 * requires 64-bit integers to encode the transitions, but with an SMT solver
 * it's possible to find state numbers such that the transitions fit within
 * 32-bit integers, as Dougall Johnson demonstrated:
 *
 * https://gist.github.com/dougallj/166e326de6ad4cf2c94be97a204c025f
 *
 * This packed representation is the reason for the seemingly odd choice of
 * state values below.
 */

/*
 * The states and transitions are #defines of int constants in the C; each
 * is an int here, converted where the C converts it (to uint32 in the
 * table's initializer, and in the comparisons with the uint32 state).
 */

/* Error */
const ERR: c_int = 0;
/* Begin */
const BGN: c_int = 11;
/* Continuation states, expect 1/2/3 continuation bytes */
const CS1: c_int = 16;
const CS2: c_int = 1;
const CS3: c_int = 5;
/* Partial states, where the first continuation byte has a restricted range */
const P3A: c_int = 6; /* Lead was E0, check for 3-byte overlong */
const P3B: c_int = 20; /* Lead was ED, check for surrogate */
const P4A: c_int = 25; /* Lead was F0, check for 4-byte overlong */
const P4B: c_int = 30; /* Lead was F4, check for too-large */
/* Begin and End are the same state */
const END: c_int = BGN;

/* the encoded state transitions for the lookup table */

/* ASCII */
const ASC: c_int = END << BGN;
/* 2-byte lead */
const L2A: c_int = CS1 << BGN;
/* 3-byte lead */
const L3A: c_int = P3A << BGN;
const L3B: c_int = CS2 << BGN;
const L3C: c_int = P3B << BGN;
/* 4-byte lead */
const L4A: c_int = P4A << BGN;
const L4B: c_int = CS3 << BGN;
const L4C: c_int = P4B << BGN;
/* continuation byte */
const CR1: c_int = (END << CS1) | (CS1 << CS2) | (CS2 << CS3) | (CS1 << P3B) | (CS2 << P4B);
const CR2: c_int = (END << CS1) | (CS1 << CS2) | (CS2 << CS3) | (CS1 << P3B) | (CS2 << P4A);
const CR3: c_int = (END << CS1) | (CS1 << CS2) | (CS2 << CS3) | (CS1 << P3A) | (CS2 << P4A);
/* invalid byte */
const ILL: c_int = ERR;

#[rustfmt::skip]
static Utf8Transition: [uint32; 256] =
[
	/* ASCII */

	ILL as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32,
	ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32,
	ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32,
	ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32,

	ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32,
	ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32,
	ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32,
	ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32,

	ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32,
	ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32,
	ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32,
	ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32,

	ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32,
	ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32,
	ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32,
	ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32, ASC as uint32,

	/* continuation bytes */

	/* 80..8F */
	CR1 as uint32, CR1 as uint32, CR1 as uint32, CR1 as uint32, CR1 as uint32, CR1 as uint32, CR1 as uint32, CR1 as uint32,
	CR1 as uint32, CR1 as uint32, CR1 as uint32, CR1 as uint32, CR1 as uint32, CR1 as uint32, CR1 as uint32, CR1 as uint32,

	/* 90..9F */
	CR2 as uint32, CR2 as uint32, CR2 as uint32, CR2 as uint32, CR2 as uint32, CR2 as uint32, CR2 as uint32, CR2 as uint32,
	CR2 as uint32, CR2 as uint32, CR2 as uint32, CR2 as uint32, CR2 as uint32, CR2 as uint32, CR2 as uint32, CR2 as uint32,

	/* A0..BF */
	CR3 as uint32, CR3 as uint32, CR3 as uint32, CR3 as uint32, CR3 as uint32, CR3 as uint32, CR3 as uint32, CR3 as uint32,
	CR3 as uint32, CR3 as uint32, CR3 as uint32, CR3 as uint32, CR3 as uint32, CR3 as uint32, CR3 as uint32, CR3 as uint32,
	CR3 as uint32, CR3 as uint32, CR3 as uint32, CR3 as uint32, CR3 as uint32, CR3 as uint32, CR3 as uint32, CR3 as uint32,
	CR3 as uint32, CR3 as uint32, CR3 as uint32, CR3 as uint32, CR3 as uint32, CR3 as uint32, CR3 as uint32, CR3 as uint32,

	/* leading bytes */

	/* C0..DF */
	ILL as uint32, ILL as uint32, L2A as uint32, L2A as uint32, L2A as uint32, L2A as uint32, L2A as uint32, L2A as uint32,
	L2A as uint32, L2A as uint32, L2A as uint32, L2A as uint32, L2A as uint32, L2A as uint32, L2A as uint32, L2A as uint32,
	L2A as uint32, L2A as uint32, L2A as uint32, L2A as uint32, L2A as uint32, L2A as uint32, L2A as uint32, L2A as uint32,
	L2A as uint32, L2A as uint32, L2A as uint32, L2A as uint32, L2A as uint32, L2A as uint32, L2A as uint32, L2A as uint32,

	/* E0..EF */
	L3A as uint32, L3B as uint32, L3B as uint32, L3B as uint32, L3B as uint32, L3B as uint32, L3B as uint32, L3B as uint32,
	L3B as uint32, L3B as uint32, L3B as uint32, L3B as uint32, L3B as uint32, L3C as uint32, L3B as uint32, L3B as uint32,

	/* F0..FF */
	L4A as uint32, L4B as uint32, L4B as uint32, L4B as uint32, L4C as uint32, ILL as uint32, ILL as uint32, ILL as uint32,
	ILL as uint32, ILL as uint32, ILL as uint32, ILL as uint32, ILL as uint32, ILL as uint32, ILL as uint32, ILL as uint32
];

unsafe fn utf8_advance(mut s: *const c_uchar, state: *mut uint32, mut len: c_int) {
    /* Note: We deliberately don't check the state's value here. */
    while len > 0 {
        /*
         * It's important that the mask value is 31: In most instruction sets,
         * a shift by a 32-bit operand is understood to be a shift by its mod
         * 32, so the compiler should elide the mask operation.
         */
        *state = Utf8Transition[*s as usize] >> (*state & 31);
        s = s.add(1);
        len -= 1;
    }

    *state &= 31;
}

unsafe extern "C" fn pg_utf8_verifystr(mut s: *const c_uchar, mut len: c_int) -> c_int {
    let start: *const c_uchar = s;
    let orig_len: c_int = len;
    let mut state: uint32 = BGN as uint32;

    /*
     * With a stride of two vector widths, gcc will unroll the loop. Even if
     * the compiler can unroll a longer loop, it's not worth it because we
     * must fall back to the byte-wise algorithm if we find any non-ASCII.
     */
    /* #define STRIDE_LENGTH (2 * sizeof(Vector8)): a size_t */
    const STRIDE_LENGTH: usize = 2 * size_of::<Vector8>();

    /*
     * len is compared with and reduced by the size_t STRIDE_LENGTH in
     * size_t, as in the C; the int arguments are the size_t converted.
     */
    if len as usize >= STRIDE_LENGTH {
        while len as usize >= STRIDE_LENGTH {
            /*
             * If the chunk is all ASCII, we can skip the full UTF-8 check,
             * but we must first check for a non-END state, which means the
             * previous chunk ended in the middle of a multibyte sequence.
             */
            if state != END as uint32 || !is_valid_ascii(s, STRIDE_LENGTH as c_int) {
                utf8_advance(s, &raw mut state, STRIDE_LENGTH as c_int);
            }

            s = s.add(STRIDE_LENGTH);
            len = (len as usize).wrapping_sub(STRIDE_LENGTH) as c_int;
        }

        /* The error state persists, so we only need to check for it here. */
        if state == ERR as uint32 {
            /*
             * Start over from the beginning with the slow path so we can
             * count the valid bytes.
             */
            len = orig_len;
            s = start;
        } else if state != END as uint32 {
            /*
             * The fast path exited in the middle of a multibyte sequence.
             * Walk backwards to find the leading byte so that the slow path
             * can resume checking from there. We must always backtrack at
             * least one byte, since the current byte could be e.g. an ASCII
             * byte after a 2-byte lead, which is invalid.
             */
            loop {
                Assert!(s > start);
                s = s.sub(1);
                len += 1;
                Assert!(IS_HIGHBIT_SET(*s as c_char) != 0);
                if pg_utf_mblen_private(s) > 1 {
                    break;
                }
            }
        }
    }

    /* check remaining bytes */
    while len > 0 {
        let l: c_int;

        /* fast path for ASCII-subset characters */
        if IS_HIGHBIT_SET(*s as c_char) == 0 {
            if *s == b'\0' {
                break;
            }
            l = 1;
        } else {
            l = pg_utf8_verifychar(s, len);
            if l == -1 {
                break;
            }
        }
        s = s.offset(l as isize);
        len -= l;
    }

    s.offset_from(start) as c_int
}

/*
 * Check for validity of a single UTF-8 encoded character
 *
 * This directly implements the rules in RFC3629.  The bizarre-looking
 * restrictions on the second byte are meant to ensure that there isn't
 * more than one encoding of a given Unicode character point; that is,
 * you may not use a longer-than-necessary byte sequence with high order
 * zero bits to represent a character that would fit in fewer bytes.
 * To do otherwise is to create security hazards (eg, create an apparent
 * non-ASCII character that decodes to plain ASCII).
 *
 * length is assumed to have been obtained by pg_utf_mblen(), and the
 * caller must have checked that that many bytes are present in the buffer.
 */
/*
 * The C's switch falls through from case 4 to 3 to 2 to 1; here each case
 * is an `if` that the larger lengths also enter, in the same order.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_utf8_islegal(source: *const c_uchar, length: c_int) -> bool {
    let mut a: c_uchar;

    if !(1..=4).contains(&length) {
        /* default: */
        /* reject lengths 5 and 6 for now */
        return false;
    }
    if length >= 4 {
        /* case 4: */
        a = *source.add(3);
        if (a as c_int) < 0x80 || a as c_int > 0xBF {
            return false;
        }
        /* pg_fallthrough; */
    }
    if length >= 3 {
        /* case 3: */
        a = *source.add(2);
        if (a as c_int) < 0x80 || a as c_int > 0xBF {
            return false;
        }
        /* pg_fallthrough; */
    }
    if length >= 2 {
        /* case 2: */
        a = *source.add(1);
        match *source as c_int {
            0xE0 => {
                if (a as c_int) < 0xA0 || a as c_int > 0xBF {
                    return false;
                }
            }
            0xED => {
                if (a as c_int) < 0x80 || a as c_int > 0x9F {
                    return false;
                }
            }
            0xF0 => {
                if (a as c_int) < 0x90 || a as c_int > 0xBF {
                    return false;
                }
            }
            0xF4 => {
                if (a as c_int) < 0x80 || a as c_int > 0x8F {
                    return false;
                }
            }
            _ => {
                if (a as c_int) < 0x80 || a as c_int > 0xBF {
                    return false;
                }
            }
        }
        /* pg_fallthrough; */
    }
    /* case 1: */
    a = *source;
    if a as c_int >= 0x80 && (a as c_int) < 0xC2 {
        return false;
    }
    if a as c_int > 0xF4 {
        return false;
    }
    true
}

/*
 * Fills the provided buffer with two bytes such that:
 *   pg_encoding_mblen(dst) == 2 && pg_encoding_verifymbstr(dst) == 0
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_encoding_set_invalid(encoding: c_int, dst: *mut c_char) {
    Assert!(pg_encoding_max_length(encoding) > 1);

    /* the int values are converted to char by the assignments */
    *dst.add(0) = (if encoding == PG_UTF8 as c_int {
        0xc0
    } else {
        NONUTF8_INVALID_BYTE0
    }) as c_char;
    *dst.add(1) = NONUTF8_INVALID_BYTE1 as c_char;
}

/*
 *-------------------------------------------------------------------
 * encoding info table
 *-------------------------------------------------------------------
 */
/*
 * The C initializes the array with designators, `[PG_SQL_ASCII] = {...}`;
 * its length is one more than the last designator's, PG_SHIFT_JIS_2004,
 * and the element no designator names, [PG_UNUSED_1], is zero: no
 * functions, maxmblen 0.  Here the array starts as all zero elements and
 * each designated element is assigned in the C's order, at compile time.
 */
const PG_WCHAR_TBL_ZERO: pg_wchar_tbl = pg_wchar_tbl {
    mb2wchar_with_len: None,
    wchar2mb_with_len: None,
    mblen: None,
    dsplen: None,
    mbverifychar: None,
    mbverifystr: None,
    maxmblen: 0,
};

/// `{mb2wchar_with_len, wchar2mb_with_len, mblen, dsplen, mbverifychar,
/// mbverifystr, maxmblen}`: one positional initializer of the table.
macro_rules! wchar_tbl {
    ($a:expr, $b:expr, $c:expr, $d:expr, $e:expr, $f:expr, $g:expr) => {
        pg_wchar_tbl {
            mb2wchar_with_len: $a,
            wchar2mb_with_len: $b,
            mblen: $c,
            dsplen: $d,
            mbverifychar: $e,
            mbverifystr: $f,
            maxmblen: $g,
        }
    };
}

#[unsafe(no_mangle)]
#[rustfmt::skip]
pub static pg_wchar_table: [pg_wchar_tbl; PG_SHIFT_JIS_2004 as usize + 1] = {
	let mut t = [PG_WCHAR_TBL_ZERO; PG_SHIFT_JIS_2004 as usize + 1];
	t[PG_SQL_ASCII as usize] = wchar_tbl!(Some(pg_ascii2wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_ascii_mblen), Some(pg_ascii_dsplen), Some(pg_ascii_verifychar), Some(pg_ascii_verifystr), 1);
	t[PG_EUC_JP as usize] = wchar_tbl!(Some(pg_eucjp2wchar_with_len), Some(pg_wchar2euc_with_len), Some(pg_eucjp_mblen), Some(pg_eucjp_dsplen), Some(pg_eucjp_verifychar), Some(pg_eucjp_verifystr), 3);
	t[PG_EUC_CN as usize] = wchar_tbl!(Some(pg_euccn2wchar_with_len), Some(pg_wchar2euc_with_len), Some(pg_euccn_mblen), Some(pg_euccn_dsplen), Some(pg_euccn_verifychar), Some(pg_euccn_verifystr), 3);
	t[PG_EUC_KR as usize] = wchar_tbl!(Some(pg_euckr2wchar_with_len), Some(pg_wchar2euc_with_len), Some(pg_euckr_mblen), Some(pg_euckr_dsplen), Some(pg_euckr_verifychar), Some(pg_euckr_verifystr), 3);
	t[PG_EUC_TW as usize] = wchar_tbl!(Some(pg_euctw2wchar_with_len), Some(pg_wchar2euc_with_len), Some(pg_euctw_mblen), Some(pg_euctw_dsplen), Some(pg_euctw_verifychar), Some(pg_euctw_verifystr), 4);
	t[PG_EUC_JIS_2004 as usize] = wchar_tbl!(Some(pg_eucjp2wchar_with_len), Some(pg_wchar2euc_with_len), Some(pg_eucjp_mblen), Some(pg_eucjp_dsplen), Some(pg_eucjp_verifychar), Some(pg_eucjp_verifystr), 3);
	t[PG_UTF8 as usize] = wchar_tbl!(Some(pg_utf2wchar_with_len), Some(pg_wchar2utf_with_len), Some(pg_utf_mblen_private), Some(pg_utf_dsplen), Some(pg_utf8_verifychar), Some(pg_utf8_verifystr), 4);
	t[PG_LATIN1 as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_LATIN2 as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_LATIN3 as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_LATIN4 as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_LATIN5 as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_LATIN6 as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_LATIN7 as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_LATIN8 as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_LATIN9 as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_LATIN10 as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_WIN1256 as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_WIN1258 as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_WIN866 as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_WIN874 as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_KOI8R as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_WIN1251 as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_WIN1252 as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_ISO_8859_5 as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_ISO_8859_6 as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_ISO_8859_7 as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_ISO_8859_8 as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_WIN1250 as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_WIN1253 as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_WIN1254 as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_WIN1255 as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_WIN1257 as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_KOI8U as usize] = wchar_tbl!(Some(pg_latin12wchar_with_len), Some(pg_wchar2single_with_len), Some(pg_latin1_mblen), Some(pg_latin1_dsplen), Some(pg_latin1_verifychar), Some(pg_latin1_verifystr), 1);
	t[PG_SJIS as usize] = wchar_tbl!(None, None, Some(pg_sjis_mblen), Some(pg_sjis_dsplen), Some(pg_sjis_verifychar), Some(pg_sjis_verifystr), 2);
	t[PG_BIG5 as usize] = wchar_tbl!(None, None, Some(pg_big5_mblen), Some(pg_big5_dsplen), Some(pg_big5_verifychar), Some(pg_big5_verifystr), 2);
	t[PG_GBK as usize] = wchar_tbl!(None, None, Some(pg_gbk_mblen), Some(pg_gbk_dsplen), Some(pg_gbk_verifychar), Some(pg_gbk_verifystr), 2);
	t[PG_UHC as usize] = wchar_tbl!(None, None, Some(pg_uhc_mblen), Some(pg_uhc_dsplen), Some(pg_uhc_verifychar), Some(pg_uhc_verifystr), 2);
	t[PG_GB18030 as usize] = wchar_tbl!(None, None, Some(pg_gb18030_mblen), Some(pg_gb18030_dsplen), Some(pg_gb18030_verifychar), Some(pg_gb18030_verifystr), 4);
	t[PG_JOHAB as usize] = wchar_tbl!(None, None, Some(pg_johab_mblen), Some(pg_johab_dsplen), Some(pg_johab_verifychar), Some(pg_johab_verifystr), 3);
	t[PG_SHIFT_JIS_2004 as usize] = wchar_tbl!(None, None, Some(pg_sjis_mblen), Some(pg_sjis_dsplen), Some(pg_sjis_verifychar), Some(pg_sjis_verifystr), 2);
	t
};

/* pg_wchar_table has the type mb/pg_wchar.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: *const [pg_wchar_tbl; 0] = &raw const pg_sys::pg_wchar_table;
        let _: *const [pg_wchar_tbl; PG_SHIFT_JIS_2004 as usize + 1] = &raw const pg_wchar_table;
    }
};

/*
 * Returns the byte length of a multibyte character.
 *
 * Choose "mblen" functions based on the input string characteristics.
 * pg_encoding_mblen() can be used when ANY of these conditions are met:
 *
 * - The input string is zero-terminated
 *
 * - The input string is known to be valid in the encoding (e.g., string
 *   converted from database encoding)
 *
 * - The encoding is not GB18030 (e.g., when only database encodings are
 *   passed to 'encoding' parameter)
 *
 * encoding==GB18030 requires examining up to two bytes to determine character
 * length.  Therefore, callers satisfying none of those conditions must use
 * pg_encoding_mblen_or_incomplete() instead, as access to mbstr[1] cannot be
 * guaranteed to be within allocation bounds.
 *
 * When dealing with text that is not certainly valid in the specified
 * encoding, the result may exceed the actual remaining string length.
 * Callers that are not prepared to deal with that should use Min(remaining,
 * pg_encoding_mblen_or_incomplete()).  For zero-terminated strings, that and
 * pg_encoding_mblen_bounded() are interchangeable.
 */
/*
 * Here and below, PG_VALID_ENCODING() bounds the index; the function
 * pointers are called without a test for NULL, as in the C (port/RULES.md
 * section 3).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_encoding_mblen(encoding: c_int, mbstr: *const c_char) -> c_int {
    if PG_VALID_ENCODING(encoding) {
        pg_wchar_table[encoding as usize].mblen.unwrap_unchecked()(mbstr as *const c_uchar)
    } else {
        pg_wchar_table[PG_SQL_ASCII as usize]
            .mblen
            .unwrap_unchecked()(mbstr as *const c_uchar)
    }
}

/*
 * Returns the byte length of a multibyte character (possibly not
 * zero-terminated), or INT_MAX if too few bytes remain to determine a length.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_encoding_mblen_or_incomplete(
    encoding: c_int,
    mbstr: *const c_char,
    remaining: usize,
) -> c_int {
    /*
     * Define zero remaining as too few, even for single-byte encodings.
     * pg_gb18030_mblen() reads one or two bytes; single-byte encodings read
     * zero; others read one.
     */
    if remaining < 1
        || (encoding == PG_GB18030 as c_int && IS_HIGHBIT_SET(*mbstr) != 0 && remaining < 2)
    {
        return INT_MAX;
    }
    pg_encoding_mblen(encoding, mbstr)
}

/*
 * Returns the byte length of a multibyte character; but not more than the
 * distance to the terminating zero byte.  For input that might lack a
 * terminating zero, use Min(remaining, pg_encoding_mblen_or_incomplete()).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_encoding_mblen_bounded(encoding: c_int, mbstr: *const c_char) -> c_int {
    /* the int length is converted to strnlen()'s size_t, the result back to int */
    strnlen(mbstr, pg_encoding_mblen(encoding, mbstr) as usize) as c_int
}

/*
 * Returns the display length of a multibyte character.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_encoding_dsplen(encoding: c_int, mbstr: *const c_char) -> c_int {
    if PG_VALID_ENCODING(encoding) {
        pg_wchar_table[encoding as usize].dsplen.unwrap_unchecked()(mbstr as *const c_uchar)
    } else {
        pg_wchar_table[PG_SQL_ASCII as usize]
            .dsplen
            .unwrap_unchecked()(mbstr as *const c_uchar)
    }
}

/*
 * Verify the first multibyte character of the given string.
 * Return its byte length if good, -1 if bad.  (See comments above for
 * full details of the mbverifychar API.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_encoding_verifymbchar(
    encoding: c_int,
    mbstr: *const c_char,
    len: c_int,
) -> c_int {
    if PG_VALID_ENCODING(encoding) {
        pg_wchar_table[encoding as usize]
            .mbverifychar
            .unwrap_unchecked()(mbstr as *const c_uchar, len)
    } else {
        pg_wchar_table[PG_SQL_ASCII as usize]
            .mbverifychar
            .unwrap_unchecked()(mbstr as *const c_uchar, len)
    }
}

/*
 * Verify that a string is valid for the given encoding.
 * Returns the number of input bytes (<= len) that form a valid string.
 * (See comments above for full details of the mbverifystr API.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_encoding_verifymbstr(
    encoding: c_int,
    mbstr: *const c_char,
    len: c_int,
) -> c_int {
    if PG_VALID_ENCODING(encoding) {
        pg_wchar_table[encoding as usize]
            .mbverifystr
            .unwrap_unchecked()(mbstr as *const c_uchar, len)
    } else {
        pg_wchar_table[PG_SQL_ASCII as usize]
            .mbverifystr
            .unwrap_unchecked()(mbstr as *const c_uchar, len)
    }
}

/*
 * fetch maximum length of a given encoding
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_encoding_max_length(encoding: c_int) -> c_int {
    Assert!(PG_VALID_ENCODING(encoding));

    /*
     * Check for the encoding despite the assert, due to some mingw versions
     * otherwise issuing bogus warnings.
     */
    if PG_VALID_ENCODING(encoding) {
        pg_wchar_table[encoding as usize].maxmblen
    } else {
        pg_wchar_table[PG_SQL_ASCII as usize].maxmblen
    }
}
