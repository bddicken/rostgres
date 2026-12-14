/*-------------------------------------------------------------------------
 *
 * like.rs
 *	  like expression handling code.
 *
 *	 NOTES
 *		A big hack of the regexp.c code!! Contributed by
 *		Keith Parks <emkxp01@mtcc.demon.co.uk> (7/95).
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	src/backend/utils/adt/like.rs
 *
 * Ported from like.c.
 *
 * Port notes.
 *
 * like.c #includes like_match.c four times; here each #include is an
 * invocation of like_match! (see like_match.rs), with the macros like.c
 * #defines before it given as macro_rules! macros of the same names, each
 * shadowing the previous definition from that point on.  The invocations
 * come in the C's order: MB, SB, C_I, UTF8.
 *
 * The C's forward declarations of the static functions have no counterpart.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_void};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, strlen};
use pg_sys::*;

use crate::like_match::like_match;
use crate::varlena::{PG_GETARG_TEXT_PP_fast, pg_newlocale_from_collation_cached};

pg_check_decl!(namelike(_));
pg_check_decl!(namenlike(_));
pg_check_decl!(textlike(_));
pg_check_decl!(textnlike(_));
pg_check_decl!(bytealike(_));
pg_check_decl!(byteanlike(_));
pg_check_decl!(nameiclike(_));
pg_check_decl!(nameicnlike(_));
pg_check_decl!(texticlike(_));
pg_check_decl!(texticnlike(_));
pg_check_decl!(like_escape(_));
pg_check_decl!(like_escape_bytea(_));

const LIKE_TRUE: c_int = 1;
const LIKE_FALSE: c_int = 0;
const LIKE_ABORT: c_int = -1;

/*--------------------
 * Support routine for MatchText. Compares given multibyte streams
 * as wide characters. If they match, returns 1 otherwise returns 0.
 *--------------------
 */
#[inline(always)]
unsafe fn wchareq(
    mut p1: *const c_char,
    p1len: c_int,
    mut p2: *const c_char,
    p2len: c_int,
) -> c_int {
    let mut p1clen: c_int;

    /* Optimization:  quickly compare the first byte. */
    if *p1 != *p2 {
        return 0;
    }

    p1clen = pg_mblen_with_len(p1, p1len);
    if pg_mblen_with_len(p2, p2len) != p1clen {
        return 0;
    }

    /* They are the same length */
    /* while (p1clen--); p1clen is not read after the loop */
    while p1clen != 0 {
        p1clen -= 1;
        /* if (*p1++ != *p2++); the pointers are not read after a return */
        if *p1 != *p2 {
            return 0;
        }
        p1 = p1.add(1);
        p2 = p2.add(1);
    }
    return 1;
}

/*
 * Formerly we had a routine iwchareq() here that tried to do case-insensitive
 * comparison of multibyte characters.  It did not work at all, however,
 * because it relied on tolower() which has a single-byte API ... and
 * towlower() wouldn't be much better since we have no suitably cheap way
 * of getting a single character transformed to the system's wchar_t format.
 * So now, we just downcase the strings using lower() and apply regular LIKE
 * comparison.  This should be revisited when we install better locale support.
 *
 * We do handle case-insensitive matching for the C locale using
 * fold-on-the-fly processing, however.
 */

/* #define NextByte(p, plen)	((p)++, (plen)--) */
macro_rules! NextByte {
    ($p:ident, $plen:ident) => {{
        $p = $p.add(1);
        $plen -= 1;
    }};
}

/*
 * PERF: SkipToByte is not in 19.0; see its use in like_match.rs.  For the
 * instantiations whose NextChar steps over every byte (single-byte, and
 * UTF8 when the byte sought can start a character), the first position
 * NextChar would reach whose byte is c is simply the first such byte (or
 * the end of the text if there is none): pg_find_byte() finds it.
 */
#[inline(always)]
unsafe fn skip_to_byte(t: &mut *const c_char, tlen: &mut c_int, c: c_char) {
    let n: c_int = pg_find_byte(*t, *tlen as usize, c) as c_int;

    *t = (*t).offset(n as isize);
    *tlen -= n;
}

/*
 * PERF: SkipToPair is not in 19.0; see its use in like_match.rs.  Where
 * SkipToByte may use skip_to_byte(), the first position NextChar would
 * reach whose byte is c0 and whose next byte, if any, is c1 is likewise the
 * first such byte: pg_find_byte_pair() finds it.
 */
#[inline(always)]
unsafe fn skip_to_pair(t: &mut *const c_char, tlen: &mut c_int, c0: c_char, c1: c_char) {
    let n: c_int = pg_find_byte_pair(*t, *tlen as usize, c0, c1) as c_int;

    *t = (*t).offset(n as isize);
    *tlen -= n;
}

/*
 * PERF: for MB_MatchText (EUC encodings), a byte equal to the one sought
 * could sit inside a character of invalid data, where NextChar would not
 * stop; and in C_IMatchText the comparison folds case.  SkipToByte leaves t
 * where it is for those two, and the loop goes on exactly as in 19.0.
 */
macro_rules! SkipToByte {
    ($t:ident, $tlen:ident, $c:ident) => {{}};
}
macro_rules! SkipToPair {
    ($t:ident, $tlen:ident, $c0:expr, $c1:expr) => {{}};
}

/* Set up to compile like_match.c for multibyte characters */
/* #define CHAREQ(p1, p1len, p2, p2len) wchareq((p1), (p1len), (p2), (p2len)) */
macro_rules! CHAREQ {
    ($p1:ident, $p1len:ident, $p2:ident, $p2len:ident) => {
        wchareq($p1, $p1len, $p2, $p2len)
    };
}
/*
 * #define NextChar(p, plen) \
 *	do { int __l = pg_mblen_with_len((p), (plen)); (p) +=__l; (plen) -=__l; } while (0)
 *
 * plen is an int or a size_t; it is converted to int for the call, and __l
 * to plen's type for the subtraction, as in C.
 */
macro_rules! NextChar {
    ($p:ident, $plen:ident) => {{
        let __l: c_int = pg_mblen_with_len($p, $plen as c_int);
        $p = $p.offset(__l as isize);
        $plen = $plen.wrapping_sub(__l as _);
    }};
}
/*
 * #define CopyAdvChar(dst, src, srclen) \
 *	do { int __l = pg_mblen_with_len((src), (srclen)); \
 *		 (srclen) -= __l; \
 *		 while (__l-- > 0) \
 *			 *(dst)++ = *(src)++; \
 *	   } while (0)
 */
macro_rules! CopyAdvChar {
    ($dst:ident, $src:ident, $srclen:ident) => {{
        let mut __l: c_int = pg_mblen_with_len($src, $srclen);
        $srclen = $srclen.wrapping_sub(__l);
        /* while (__l-- > 0); __l is not read after the loop */
        while __l > 0 {
            __l -= 1;
            *$dst = *$src;
            $dst = $dst.add(1);
            $src = $src.add(1);
        }
    }};
}

/* #define MatchText	MB_MatchText */
/* #define do_like_escape	MB_do_like_escape */

/* #include "like_match.c" */
like_match! {
    MatchText: MB_MatchText,
    NextByte: NextByte,
    NextChar: NextChar,
    SkipToByte: SkipToByte,
    SkipToPair: SkipToPair,
    MATCH_LOWER: false,
    do_like_escape: MB_do_like_escape,
    CHAREQ: CHAREQ,
    CopyAdvChar: CopyAdvChar,
}

/* Set up to compile like_match.c for single-byte characters */
/* #define CHAREQ(p1, p1len, p2, p2len) (*(p1) == *(p2)) */
macro_rules! CHAREQ {
    ($p1:ident, $p1len:ident, $p2:ident, $p2len:ident) => {
        (*$p1 == *$p2) as c_int
    };
}
/* #define NextChar(p, plen) NextByte((p), (plen)) */
macro_rules! NextChar {
    ($p:ident, $plen:ident) => {
        NextByte!($p, $plen)
    };
}
/* #define CopyAdvChar(dst, src, srclen) (*(dst)++ = *(src)++, (srclen)--) */
macro_rules! CopyAdvChar {
    ($dst:ident, $src:ident, $srclen:ident) => {{
        *$dst = *$src;
        $dst = $dst.add(1);
        $src = $src.add(1);
        $srclen -= 1;
    }};
}

/* PERF: single-byte NextChar is NextByte: every position is reached. */
macro_rules! SkipToByte {
    ($t:ident, $tlen:ident, $c:ident) => {
        skip_to_byte(&mut $t, &mut $tlen, $c)
    };
}
macro_rules! SkipToPair {
    ($t:ident, $tlen:ident, $c0:expr, $c1:expr) => {
        skip_to_pair(&mut $t, &mut $tlen, $c0, $c1)
    };
}

/* #define MatchText	SB_MatchText */
/* #define do_like_escape	SB_do_like_escape */

/* #include "like_match.c" */
like_match! {
    MatchText: SB_MatchText,
    NextByte: NextByte,
    NextChar: NextChar,
    SkipToByte: SkipToByte,
    SkipToPair: SkipToPair,
    MATCH_LOWER: false,
    do_like_escape: SB_do_like_escape,
    CHAREQ: CHAREQ,
    CopyAdvChar: CopyAdvChar,
}

/* setup to compile like_match.c for case-insensitive matches in C locale */
/* #define MATCH_LOWER */
/* #define NextChar(p, plen) NextByte((p), (plen)) */
macro_rules! NextChar {
    ($p:ident, $plen:ident) => {
        NextByte!($p, $plen)
    };
}
/* PERF: case folding, see above: no skipping. */
macro_rules! SkipToByte {
    ($t:ident, $tlen:ident, $c:ident) => {{}};
}
macro_rules! SkipToPair {
    ($t:ident, $tlen:ident, $c0:expr, $c1:expr) => {{}};
}

/* #define MatchText C_IMatchText */

/* #include "like_match.c" */
like_match! {
    MatchText: C_IMatchText,
    NextByte: NextByte,
    NextChar: NextChar,
    SkipToByte: SkipToByte,
    SkipToPair: SkipToPair,
    MATCH_LOWER: true,
}

/* setup to compile like_match.c for UTF8 encoding, using fast NextChar */

/*
 * #define NextChar(p, plen) \
 *	do { (p)++; (plen)--; } while ((plen) > 0 && (*(p) & 0xC0) == 0x80 )
 */
macro_rules! NextChar {
    ($p:ident, $plen:ident) => {
        loop {
            $p = $p.add(1);
            $plen -= 1;
            if !($plen > 0 && (*$p as c_int & 0xC0) == 0x80) {
                break;
            }
        }
    };
}
/*
 * PERF: from a character start, the UTF8 NextChar reaches exactly the
 * following positions whose byte is not a continuation byte (10xxxxxx).  If
 * the byte sought is not one either, the first position reached whose byte
 * is c is the first byte equal to c.  Otherwise (a pattern that is not valid
 * UTF8) t is left where it is.
 */
macro_rules! SkipToByte {
    ($t:ident, $tlen:ident, $c:ident) => {
        if ($c as c_int & 0xC0) != 0x80 {
            skip_to_byte(&mut $t, &mut $tlen, $c)
        }
    };
}
macro_rules! SkipToPair {
    ($t:ident, $tlen:ident, $c0:expr, $c1:expr) => {
        if ($c0 as c_int & 0xC0) != 0x80 {
            skip_to_pair(&mut $t, &mut $tlen, $c0, $c1)
        }
    };
}

/* #define MatchText	UTF8_MatchText */

/* #include "like_match.c" */
like_match! {
    MatchText: UTF8_MatchText,
    NextByte: NextByte,
    NextChar: NextChar,
    SkipToByte: SkipToByte,
    SkipToPair: SkipToPair,
    MATCH_LOWER: false,
}

/* Generic for all cases not requiring inline case-folding */
#[inline(always)]
unsafe fn GenericMatchText(
    s: *const c_char,
    slen: c_int,
    p: *const c_char,
    plen: c_int,
    collation: Oid,
) -> c_int {
    pg_func!(GenericMatchText);
    let locale: pg_locale_t;

    if !OidIsValid(collation) {
        /*
         * This typically means that the parser could not resolve a conflict
         * of implicit collations, so report it that way.
         */
        ereport!(
            ERROR,
            errcode(ERRCODE_INDETERMINATE_COLLATION),
            errmsg!("could not determine which collation to use for LIKE"),
            errhint!("Use the COLLATE clause to set the collation explicitly.")
        );
    }

    locale = pg_newlocale_from_collation_cached(collation);

    if pg_database_encoding_max_length() == 1 {
        return SB_MatchText(s, slen, p, plen, locale);
    } else if GetDatabaseEncoding() == PG_UTF8 as c_int {
        return UTF8_MatchText(s, slen, p, plen, locale);
    } else {
        return MB_MatchText(s, slen, p, plen, locale);
    }
}

#[inline(always)]
unsafe fn Generic_Text_IC_like(mut str: *mut text, mut pat: *mut text, collation: Oid) -> c_int {
    pg_func!(Generic_Text_IC_like);
    let s: *mut c_char;
    let p: *mut c_char;
    let slen: c_int;
    let plen: c_int;
    let locale: pg_locale_t;

    if !OidIsValid(collation) {
        /*
         * This typically means that the parser could not resolve a conflict
         * of implicit collations, so report it that way.
         */
        ereport!(
            ERROR,
            errcode(ERRCODE_INDETERMINATE_COLLATION),
            errmsg!("could not determine which collation to use for ILIKE"),
            errhint!("Use the COLLATE clause to set the collation explicitly.")
        );
    }

    locale = pg_newlocale_from_collation_cached(collation);

    if !(*locale).deterministic {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("nondeterministic collations are not supported for ILIKE")
        );
    }

    /*
     * For efficiency reasons, in the C locale we don't call lower() on the
     * pattern and text, but instead lowercase each character lazily. This
     * only works for single-byte encodings, otherwise "_" may incorrectly
     * match an incomplete byte sequence.
     *
     * XXX: use casefolding instead?
     */

    if (*locale).ctype_is_c && pg_database_encoding_max_length() == 1 {
        p = VARDATA_ANY(pat);
        plen = VARSIZE_ANY_EXHDR(pat) as c_int;
        s = VARDATA_ANY(str);
        slen = VARSIZE_ANY_EXHDR(str) as c_int;
        return C_IMatchText(s, slen, p, plen, locale);
    } else {
        pat = DatumGetTextPP(DirectFunctionCall1Coll(
            Some(lower),
            collation,
            PointerGetDatum(pat),
        ));
        p = VARDATA_ANY(pat);
        plen = VARSIZE_ANY_EXHDR(pat) as c_int;
        str = DatumGetTextPP(DirectFunctionCall1Coll(
            Some(lower),
            collation,
            PointerGetDatum(str),
        ));
        s = VARDATA_ANY(str);
        slen = VARSIZE_ANY_EXHDR(str) as c_int;

        if GetDatabaseEncoding() == PG_UTF8 as c_int {
            return UTF8_MatchText(s, slen, p, plen, null_mut());
        } else if pg_database_encoding_max_length() > 1 {
            return MB_MatchText(s, slen, p, plen, null_mut());
        } else {
            return SB_MatchText(s, slen, p, plen, null_mut());
        }
    }
}

/*
 *	interface routines called by the function manager
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn namelike(fcinfo: FunctionCallInfo) -> Datum {
    let str: Name = PG_GETARG_NAME(fcinfo, 0);
    let pat: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let result: bool;
    let s: *mut c_char;
    let p: *mut c_char;
    let slen: c_int;
    let plen: c_int;

    s = NameStr(str);
    slen = strlen(s) as c_int;
    p = VARDATA_ANY(pat);
    plen = VARSIZE_ANY_EXHDR(pat) as c_int;

    result = GenericMatchText(s, slen, p, plen, PG_GET_COLLATION(fcinfo)) == LIKE_TRUE;

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn namenlike(fcinfo: FunctionCallInfo) -> Datum {
    let str: Name = PG_GETARG_NAME(fcinfo, 0);
    let pat: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let result: bool;
    let s: *mut c_char;
    let p: *mut c_char;
    let slen: c_int;
    let plen: c_int;

    s = NameStr(str);
    slen = strlen(s) as c_int;
    p = VARDATA_ANY(pat);
    plen = VARSIZE_ANY_EXHDR(pat) as c_int;

    result = GenericMatchText(s, slen, p, plen, PG_GET_COLLATION(fcinfo)) != LIKE_TRUE;

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn textlike(fcinfo: FunctionCallInfo) -> Datum {
    let str: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 0);
    let pat: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 1);
    let result: bool;
    let s: *mut c_char;
    let p: *mut c_char;
    let slen: c_int;
    let plen: c_int;

    s = VARDATA_ANY(str);
    slen = VARSIZE_ANY_EXHDR(str) as c_int;
    p = VARDATA_ANY(pat);
    plen = VARSIZE_ANY_EXHDR(pat) as c_int;

    result = GenericMatchText(s, slen, p, plen, PG_GET_COLLATION(fcinfo)) == LIKE_TRUE;

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn textnlike(fcinfo: FunctionCallInfo) -> Datum {
    let str: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 0);
    let pat: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 1);
    let result: bool;
    let s: *mut c_char;
    let p: *mut c_char;
    let slen: c_int;
    let plen: c_int;

    s = VARDATA_ANY(str);
    slen = VARSIZE_ANY_EXHDR(str) as c_int;
    p = VARDATA_ANY(pat);
    plen = VARSIZE_ANY_EXHDR(pat) as c_int;

    result = GenericMatchText(s, slen, p, plen, PG_GET_COLLATION(fcinfo)) != LIKE_TRUE;

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bytealike(fcinfo: FunctionCallInfo) -> Datum {
    let str: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let pat: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 1);
    let result: bool;
    let s: *mut c_char;
    let p: *mut c_char;
    let slen: c_int;
    let plen: c_int;

    s = VARDATA_ANY(str);
    slen = VARSIZE_ANY_EXHDR(str) as c_int;
    p = VARDATA_ANY(pat);
    plen = VARSIZE_ANY_EXHDR(pat) as c_int;

    result = SB_MatchText(s, slen, p, plen, null_mut()) == LIKE_TRUE;

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn byteanlike(fcinfo: FunctionCallInfo) -> Datum {
    let str: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let pat: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 1);
    let result: bool;
    let s: *mut c_char;
    let p: *mut c_char;
    let slen: c_int;
    let plen: c_int;

    s = VARDATA_ANY(str);
    slen = VARSIZE_ANY_EXHDR(str) as c_int;
    p = VARDATA_ANY(pat);
    plen = VARSIZE_ANY_EXHDR(pat) as c_int;

    result = SB_MatchText(s, slen, p, plen, null_mut()) != LIKE_TRUE;

    BoolGetDatum(result)
}

/*
 * Case-insensitive versions
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nameiclike(fcinfo: FunctionCallInfo) -> Datum {
    let str: Name = PG_GETARG_NAME(fcinfo, 0);
    let pat: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let result: bool;
    let strtext: *mut text;

    strtext = DatumGetTextPP(DirectFunctionCall1(name_text, NameGetDatum(str)));
    result = Generic_Text_IC_like(strtext, pat, PG_GET_COLLATION(fcinfo)) == LIKE_TRUE;

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nameicnlike(fcinfo: FunctionCallInfo) -> Datum {
    let str: Name = PG_GETARG_NAME(fcinfo, 0);
    let pat: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let result: bool;
    let strtext: *mut text;

    strtext = DatumGetTextPP(DirectFunctionCall1(name_text, NameGetDatum(str)));
    result = Generic_Text_IC_like(strtext, pat, PG_GET_COLLATION(fcinfo)) != LIKE_TRUE;

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn texticlike(fcinfo: FunctionCallInfo) -> Datum {
    let str: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 0);
    let pat: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 1);
    let result: bool;

    result = Generic_Text_IC_like(str, pat, PG_GET_COLLATION(fcinfo)) == LIKE_TRUE;

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn texticnlike(fcinfo: FunctionCallInfo) -> Datum {
    let str: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 0);
    let pat: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 1);
    let result: bool;

    result = Generic_Text_IC_like(str, pat, PG_GET_COLLATION(fcinfo)) != LIKE_TRUE;

    BoolGetDatum(result)
}

/*
 * like_escape() --- given a pattern and an ESCAPE string,
 * convert the pattern to use Postgres' standard backslash escape convention.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn like_escape(fcinfo: FunctionCallInfo) -> Datum {
    let pat: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let esc: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let result: *mut text;

    if pg_database_encoding_max_length() == 1 {
        result = SB_do_like_escape(pat, esc);
    } else {
        result = MB_do_like_escape(pat, esc);
    }

    PointerGetDatum(result)
}

/*
 * like_escape_bytea() --- given a pattern and an ESCAPE string,
 * convert the pattern to use Postgres' standard backslash escape convention.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn like_escape_bytea(fcinfo: FunctionCallInfo) -> Datum {
    let pat: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let esc: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 1);
    let result: *mut bytea = SB_do_like_escape(pat as *mut text, esc as *mut text);

    PointerGetDatum(result as *mut bytea)
}
