/*-------------------------------------------------------------------------
 *
 * scansup.rs
 *	  scanner support routines used by the core lexer
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/parser/scansup.rs
 *
 * Ported from scansup.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar};

use pg_sys::libc::{isupper, tolower};
use pg_sys::*;

pg_check_decl!(downcase_truncate_identifier(_, _, _));
pg_check_decl!(downcase_identifier(_, _, _, _));
pg_check_decl!(truncate_identifier(_, _, _));
pg_check_decl!(scanner_isspace(_));

/*
 * downcase_truncate_identifier() --- do appropriate downcasing and
 * truncation of an unquoted identifier.  Optionally warn of truncation.
 *
 * Returns a palloc'd string containing the adjusted identifier.
 *
 * Note: in some usages the passed string is not null-terminated.
 *
 * Note: the API of this function is designed to allow for downcasing
 * transformations that increase the string length, but we don't yet
 * support that.  If you want to implement it, you'll need to fix
 * SplitIdentifierString() in utils/adt/varlena.c.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn downcase_truncate_identifier(
    ident: *const c_char,
    len: c_int,
    warn: bool,
) -> *mut c_char {
    downcase_identifier(ident, len, warn, true)
}

/*
 * a workhorse for downcase_truncate_identifier
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn downcase_identifier(
    ident: *const c_char,
    len: c_int,
    warn: bool,
    truncate: bool,
) -> *mut c_char {
    let result: *mut c_char;
    let mut i: c_int;
    let enc_is_single_byte: bool;

    result = palloc(len.wrapping_add(1) as Size) as *mut c_char;
    enc_is_single_byte = pg_database_encoding_max_length() == 1;

    /*
     * SQL99 specifies Unicode-aware case normalization, which we don't yet
     * have the infrastructure for.  Instead we use tolower() to provide a
     * locale-aware translation.  However, there are some locales where this
     * is not right either (eg, Turkish may do strange things with 'i' and
     * 'I').  Our current compromise is to use tolower() for characters with
     * the high bit set, as long as they aren't part of a multi-byte
     * character, and use an ASCII-only downcasing for 7-bit characters.
     */
    i = 0;

    /*
     * PERF: eight bytes at a time while they are all 7-bit ASCII, for which
     * the loop below only maps 'A'-'Z' to 'a'-'z': the same bytes.  A word
     * with a byte with the high bit set is left to the loop.
     */
    while i + 8 <= len {
        let w: u64 = (ident.offset(i as isize) as *const u64).read_unaligned();
        if w & 0x8080_8080_8080_8080 != 0 {
            break;
        }
        *(result.offset(i as isize) as *mut u64) = ascii_word_to_lower(w);
        i += 8;
    }
    while i < len {
        let mut ch: c_uchar = *ident.offset(i as isize) as c_uchar;

        if ch >= b'A' && ch <= b'Z' {
            ch += b'a' - b'A';
        } else if enc_is_single_byte
            && IS_HIGHBIT_SET(ch as c_char) != 0
            && isupper(ch as c_int) != 0
        {
            ch = tolower(ch as c_int) as c_uchar;
        }
        *result.offset(i as isize) = ch as c_char;
        i += 1;
    }
    *result.offset(i as isize) = b'\0' as c_char;

    if i >= NAMEDATALEN as c_int && truncate {
        truncate_identifier(result, i, warn);
    }

    result
}

/*
 * PERF: w with each byte 'A'-'Z' mapped to 'a'-'z', for a word whose bytes
 * are all below 0x80.  Adding 0x80 - 'A' to a byte sets its high bit if and
 * only if the byte is at least 'A', adding 0x7f - 'Z' if and only if it is
 * above 'Z'; neither sum carries into the next byte, as every byte is below
 * 0x80.  The bytes with the first bit and not the second are the capitals,
 * and 0x20 is added to each of them.
 */
#[inline(always)]
fn ascii_word_to_lower(w: u64) -> u64 {
    const ONES: u64 = 0x0101_0101_0101_0101;
    let ge_a: u64 = w.wrapping_add(ONES * (0x80 - b'A' as u64));
    let gt_z: u64 = w.wrapping_add(ONES * (0x7f - b'Z' as u64));
    let upper: u64 = ge_a & !gt_z & (ONES * 0x80);
    w | (upper >> 2)
}

/*
 * truncate_identifier() --- truncate an identifier to NAMEDATALEN-1 bytes.
 *
 * The given string is modified in-place, if necessary.  A warning is
 * issued if requested.
 *
 * We require the caller to pass in the string length since this saves a
 * strlen() call in some common usages.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn truncate_identifier(ident: *mut c_char, mut len: c_int, warn: bool) {
    pg_func!(truncate_identifier);
    if len >= NAMEDATALEN as c_int {
        len = pg_mbcliplen(ident, len, NAMEDATALEN as c_int - 1);
        if warn {
            ereport!(
                NOTICE,
                errcode(ERRCODE_NAME_TOO_LONG),
                errmsg!(
                    "identifier \"%s\" will be truncated to \"%.*s\"",
                    ident,
                    len,
                    ident
                )
            );
        }
        *ident.offset(len as isize) = b'\0' as c_char;
    }
}

/*
 * scanner_isspace() --- return true if flex scanner considers char whitespace
 *
 * This should be used instead of the potentially locale-dependent isspace()
 * function when it's important to match the lexer's behavior.
 *
 * In principle we might need similar functions for isalnum etc, but for the
 * moment only isspace seems needed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn scanner_isspace(ch: c_char) -> bool {
    /* This must match scan.l's list of {space} characters */
    if ch == b' ' as c_char
        || ch == b'\t' as c_char
        || ch == b'\n' as c_char
        || ch == b'\r' as c_char
        || ch == b'\x0B' as c_char /* '\v' */
        || ch == b'\x0C' as c_char
    /* '\f' */
    {
        return true;
    }
    false
}
