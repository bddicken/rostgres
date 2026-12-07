/*-------------------------------------------------------------------------
 *
 * pgstrcasecmp.rs
 *	   Portable SQL-like case-independent comparisons and conversions.
 *
 * SQL99 specifies Unicode-aware case normalization, which we don't yet
 * have the infrastructure for.  Instead we use tolower() to provide a
 * locale-aware translation.  However, there are some locales where this
 * is not right either (eg, Turkish may do strange things with 'i' and
 * 'I').  Our current compromise is to use tolower() for characters with
 * the high bit set, and use an ASCII-only downcasing for 7-bit
 * characters.
 *
 * NB: this code should match downcase_truncate_identifier() in scansup.c.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 * src/port/pgstrcasecmp.rs
 *
 * Ported from pgstrcasecmp.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar};

use pg_sys::libc::{islower, isupper, tolower, toupper};
use pg_sys::*;

pg_check_decl!(pg_strcasecmp(_, _));
pg_check_decl!(pg_strncasecmp(_, _, _));
pg_check_decl!(pg_toupper(_));
pg_check_decl!(pg_tolower(_));

/*
 * The additions of 'a' - 'A' are made in int and stored back into the
 * unsigned char; the character is an upper-case ASCII letter there, so the
 * result fits.  tolower() and toupper() return an int that the C converts
 * to unsigned char on assignment.
 */

/*
 * Case-independent comparison of two null-terminated strings.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strcasecmp(mut s1: *const c_char, mut s2: *const c_char) -> c_int {
    loop {
        let mut ch1: c_uchar = *s1 as c_uchar;
        s1 = s1.add(1);
        let mut ch2: c_uchar = *s2 as c_uchar;
        s2 = s2.add(1);

        if ch1 != ch2 {
            if ch1 >= b'A' && ch1 <= b'Z' {
                ch1 = (ch1 as c_int + (b'a' as c_int - b'A' as c_int)) as c_uchar;
            } else if IS_HIGHBIT_SET(ch1 as c_char) != 0 && isupper(ch1 as c_int) != 0 {
                ch1 = tolower(ch1 as c_int) as c_uchar;
            }

            if ch2 >= b'A' && ch2 <= b'Z' {
                ch2 = (ch2 as c_int + (b'a' as c_int - b'A' as c_int)) as c_uchar;
            } else if IS_HIGHBIT_SET(ch2 as c_char) != 0 && isupper(ch2 as c_int) != 0 {
                ch2 = tolower(ch2 as c_int) as c_uchar;
            }

            if ch1 != ch2 {
                return ch1 as c_int - ch2 as c_int;
            }
        }
        if ch1 == 0 {
            break;
        }
    }
    0
}

/*
 * Case-independent comparison of two not-necessarily-null-terminated strings.
 * At most n bytes will be examined from each string.
 */
/* while (n-- > 0): n is not read after the loop */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strncasecmp(
    mut s1: *const c_char,
    mut s2: *const c_char,
    mut n: usize,
) -> c_int {
    while n > 0 {
        n -= 1;
        let mut ch1: c_uchar = *s1 as c_uchar;
        s1 = s1.add(1);
        let mut ch2: c_uchar = *s2 as c_uchar;
        s2 = s2.add(1);

        if ch1 != ch2 {
            if ch1 >= b'A' && ch1 <= b'Z' {
                ch1 = (ch1 as c_int + (b'a' as c_int - b'A' as c_int)) as c_uchar;
            } else if IS_HIGHBIT_SET(ch1 as c_char) != 0 && isupper(ch1 as c_int) != 0 {
                ch1 = tolower(ch1 as c_int) as c_uchar;
            }

            if ch2 >= b'A' && ch2 <= b'Z' {
                ch2 = (ch2 as c_int + (b'a' as c_int - b'A' as c_int)) as c_uchar;
            } else if IS_HIGHBIT_SET(ch2 as c_char) != 0 && isupper(ch2 as c_int) != 0 {
                ch2 = tolower(ch2 as c_int) as c_uchar;
            }

            if ch1 != ch2 {
                return ch1 as c_int - ch2 as c_int;
            }
        }
        if ch1 == 0 {
            break;
        }
    }
    0
}

/*
 * Fold a character to upper case.
 *
 * Unlike some versions of toupper(), this is safe to apply to characters
 * that aren't lower case letters.  Note however that the whole thing is
 * a bit bogus for multibyte character sets.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_toupper(mut ch: c_uchar) -> c_uchar {
    if ch >= b'a' && ch <= b'z' {
        ch = (ch as c_int + (b'A' as c_int - b'a' as c_int)) as c_uchar;
    } else if IS_HIGHBIT_SET(ch as c_char) != 0 && islower(ch as c_int) != 0 {
        ch = toupper(ch as c_int) as c_uchar;
    }
    ch
}

/*
 * Fold a character to lower case.
 *
 * Unlike some versions of tolower(), this is safe to apply to characters
 * that aren't upper case letters.  Note however that the whole thing is
 * a bit bogus for multibyte character sets.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_tolower(mut ch: c_uchar) -> c_uchar {
    if ch >= b'A' && ch <= b'Z' {
        ch = (ch as c_int + (b'a' as c_int - b'A' as c_int)) as c_uchar;
    } else if IS_HIGHBIT_SET(ch as c_char) != 0 && isupper(ch as c_int) != 0 {
        ch = tolower(ch as c_int) as c_uchar;
    }
    ch
}
