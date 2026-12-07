/*-------------------------------------------------------------------------
 *
 * kwlookup.rs
 *	  Key word lookup for PostgreSQL
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/common/kwlookup.rs
 *
 * Ported from kwlookup.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};

use pg_sys::libc::strlen;
use pg_sys::*;

pg_check_decl!(ScanKeywordLookup(_, _));

/*
 * ScanKeywordLookup - see if a given word is a keyword
 *
 * The list of keywords to be matched against is passed as a ScanKeywordList.
 *
 * Returns the keyword number (0..N-1) of the keyword, or -1 if no match.
 * Callers typically use the keyword number to index into information
 * arrays, but that is no concern of this code.
 *
 * The match is done case-insensitively.  Note that we deliberately use a
 * dumbed-down case conversion that will only translate 'A'-'Z' into 'a'-'z',
 * even if we are in a locale where tolower() would produce more or different
 * translations.  This is to conform to the SQL99 spec, which says that
 * keywords are to be matched in this way even though non-keyword identifiers
 * receive a different case-normalization mapping.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ScanKeywordLookup(
    mut str: *const c_char,
    keywords: *const ScanKeywordList,
) -> c_int {
    let len: usize;
    let h: c_int;
    let mut kw: *const c_char;

    /*
     * Reject immediately if too long to be any keyword.  This saves useless
     * hashing and downcasing work on long strings.
     */
    len = strlen(str);
    if len > (*keywords).max_kw_len as usize {
        return -1;
    }

    /*
     * Compute the hash function.  We assume it was generated to produce
     * case-insensitive results.  Since it's a perfect hash, we need only
     * match to the specific keyword it identifies.
     */
    h = (*keywords).hash.unwrap_unchecked()(str as *const c_void, len);

    /* An out-of-range result implies no match */
    if h < 0 || h >= (*keywords).num_keywords {
        return -1;
    }

    /*
     * Compare character-by-character to see if we have a match, applying an
     * ASCII-only downcasing to the input characters.  We must not use
     * tolower() since it may produce the wrong translation in some locales
     * (eg, Turkish).
     */
    kw = GetScanKeyword(h, keywords);
    while *str != b'\0' as c_char {
        let mut ch: c_char = *str;
        str = str.add(1);

        if ch >= b'A' as c_char && ch <= b'Z' as c_char {
            ch = (ch as c_int + (b'a' as c_int - b'A' as c_int)) as c_char;
        }
        let kwch: c_char = *kw;
        kw = kw.add(1);
        if ch != kwch {
            return -1;
        }
    }
    if *kw != b'\0' as c_char {
        return -1;
    }

    /* Success! */
    h
}
