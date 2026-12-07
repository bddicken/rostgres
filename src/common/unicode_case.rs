/*-------------------------------------------------------------------------
 * unicode_case.rs
 *		Unicode case mapping and case conversion.
 *
 * Portions Copyright (c) 2017-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/common/unicode_case.rs
 *
 * Ported from unicode_case.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links this
 * port.  The tables of common/unicode_case_table.h are translated into Rust
 * at build time (src/common/unicode/tables_to_rust.rs) and included where
 * the C includes the header.
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_char, c_int, c_uchar, c_void};
use core::ptr::{null, null_mut};

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(unicode_lowercase_simple(_));
pg_check_decl!(unicode_titlecase_simple(_));
pg_check_decl!(unicode_uppercase_simple(_));
pg_check_decl!(unicode_casefold_simple(_));
pg_check_decl!(unicode_strlower(_, _, _, _, _));
pg_check_decl!(unicode_strtitle(_, _, _, _, _, _, _));
pg_check_decl!(unicode_strupper(_, _, _, _, _));
pg_check_decl!(unicode_strfold(_, _, _, _, _));

/* #include "common/unicode_case_table.h" */
include!(concat!(env!("OUT_DIR"), "/unicode_case_table.rs"));

#[derive(Clone, Copy, PartialEq)]
enum CaseMapResult {
    CASEMAP_SELF,
    CASEMAP_SIMPLE,
    CASEMAP_SPECIAL,
}
use CaseMapResult::*;

/*
 * Map for each case kind.
 */
static casekind_map: StaticConst<[*const char32_t; NCaseKind as usize]> = StaticConst({
    let mut m: [*const char32_t; NCaseKind as usize] = [null(); NCaseKind as usize];
    m[CaseLower as usize] = (&raw const case_map_lower).cast::<char32_t>();
    m[CaseTitle as usize] = (&raw const case_map_title).cast::<char32_t>();
    m[CaseUpper as usize] = (&raw const case_map_upper).cast::<char32_t>();
    m[CaseFold as usize] = (&raw const case_map_fold).cast::<char32_t>();
    m
});

#[unsafe(no_mangle)]
pub unsafe extern "C" fn unicode_lowercase_simple(code: char32_t) -> char32_t {
    let cp: char32_t = find_case_map(code, (&raw const case_map_lower).cast::<char32_t>());

    if cp != 0 { cp } else { code }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn unicode_titlecase_simple(code: char32_t) -> char32_t {
    let cp: char32_t = find_case_map(code, (&raw const case_map_title).cast::<char32_t>());

    if cp != 0 { cp } else { code }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn unicode_uppercase_simple(code: char32_t) -> char32_t {
    let cp: char32_t = find_case_map(code, (&raw const case_map_upper).cast::<char32_t>());

    if cp != 0 { cp } else { code }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn unicode_casefold_simple(code: char32_t) -> char32_t {
    let cp: char32_t = find_case_map(code, (&raw const case_map_fold).cast::<char32_t>());

    if cp != 0 { cp } else { code }
}

/*
 * unicode_strlower()
 *
 * Convert src to lowercase, and return the result length (not including
 * terminating NUL).
 *
 * String src must be encoded in UTF-8.
 *
 * Result string is stored in dst, truncating if larger than dstsize. If
 * dstsize is greater than the result length, dst will be NUL-terminated;
 * otherwise not.
 *
 * If dstsize is zero, dst may be NULL. This is useful for calculating the
 * required buffer size before allocating.
 *
 * If full is true, use special case mappings if available and if the
 * conditions are satisfied.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn unicode_strlower(
    dst: *mut c_char,
    dstsize: usize,
    src: *const c_char,
    srclen: usize,
    full: bool,
) -> usize {
    convert_case(dst, dstsize, src, srclen, CaseLower, full, None, null_mut())
}

/*
 * unicode_strtitle()
 *
 * Convert src to titlecase, and return the result length (not including
 * terminating NUL).
 *
 * String src must be encoded in UTF-8.
 *
 * Result string is stored in dst, truncating if larger than dstsize. If
 * dstsize is greater than the result length, dst will be NUL-terminated;
 * otherwise not.
 *
 * If dstsize is zero, dst may be NULL. This is useful for calculating the
 * required buffer size before allocating.
 *
 * If full is true, use special case mappings if available and if the
 * conditions are satisfied. Otherwise, use only simple mappings and use
 * uppercase instead of titlecase.
 *
 * Titlecasing requires knowledge about word boundaries, which is provided by
 * the callback wbnext. A word boundary is the offset of the start of a word
 * or the offset of the character immediately following a word.
 *
 * The caller is expected to initialize and free the callback state
 * wbstate. The callback should first return offset 0 for the first boundary;
 * then the offset of each subsequent word boundary; then the total length of
 * the string to indicate the final boundary.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn unicode_strtitle(
    dst: *mut c_char,
    dstsize: usize,
    src: *const c_char,
    srclen: usize,
    full: bool,
    wbnext: WordBoundaryNext,
    wbstate: *mut c_void,
) -> usize {
    convert_case(dst, dstsize, src, srclen, CaseTitle, full, wbnext, wbstate)
}

/*
 * unicode_strupper()
 *
 * Convert src to uppercase, and return the result length (not including
 * terminating NUL).
 *
 * String src must be encoded in UTF-8.
 *
 * Result string is stored in dst, truncating if larger than dstsize. If
 * dstsize is greater than the result length, dst will be NUL-terminated;
 * otherwise not.
 *
 * If dstsize is zero, dst may be NULL. This is useful for calculating the
 * required buffer size before allocating.
 *
 * If full is true, use special case mappings if available and if the
 * conditions are satisfied.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn unicode_strupper(
    dst: *mut c_char,
    dstsize: usize,
    src: *const c_char,
    srclen: usize,
    full: bool,
) -> usize {
    convert_case(dst, dstsize, src, srclen, CaseUpper, full, None, null_mut())
}

/*
 * unicode_strfold()
 *
 * Case fold src, and return the result length (not including terminating
 * NUL).
 *
 * String src must be encoded in UTF-8.
 *
 * Result string is stored in dst, truncating if larger than dstsize. If
 * dstsize is greater than the result length, dst will be NUL-terminated;
 * otherwise not.
 *
 * If dstsize is zero, dst may be NULL. This is useful for calculating the
 * required buffer size before allocating.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn unicode_strfold(
    dst: *mut c_char,
    dstsize: usize,
    src: *const c_char,
    srclen: usize,
    full: bool,
) -> usize {
    convert_case(dst, dstsize, src, srclen, CaseFold, full, None, null_mut())
}

/* local version of pg_utf_mblen() to be inlinable */
#[inline]
unsafe fn utf8_mblen(s: *const c_uchar) -> c_int {
    if (*s & 0x80) == 0 {
        1
    } else if (*s & 0xe0) == 0xc0 {
        2
    } else if (*s & 0xf0) == 0xe0 {
        3
    } else if (*s & 0xf8) == 0xf0 {
        4
    } else {
        -1
    }
}

/*
 * Implement Unicode Default Case Conversion algorithm.
 *
 * If str_casekind is CaseLower or CaseUpper, map each character in the string
 * for which a mapping is available.
 *
 * If str_casekind is CaseTitle, maps characters found on a word boundary to
 * titlecase (or uppercase if full is false) and other characters to
 * lowercase. NB: does not currently implement the Unicode behavior in which
 * the word boundary is adjusted to the next Cased character. That behavior
 * could be implemented as an option, but it doesn't match the default
 * behavior of ICU, nor does it match the documented behavior of INITCAP().
 *
 * If full is true, use special mappings for relevant characters, which can
 * map a single codepoint to multiple codepoints, or depend on conditions.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn convert_case(
    dst: *mut c_char,
    dstsize: usize,
    src: *const c_char,
    srclen: usize,
    str_casekind: CaseKind,
    full: bool,
    wbnext: WordBoundaryNext,
    wbstate: *mut c_void,
) -> usize {
    /* character CaseKind varies while titlecasing */
    let mut chr_casekind: CaseKind = str_casekind;
    let mut srcoff: usize = 0;
    let mut result_len: usize = 0;
    let mut boundary: usize = 0;

    Assert!(
        (str_casekind == CaseTitle && wbnext.is_some() && !wbstate.is_null())
            || (str_casekind != CaseTitle && wbnext.is_none() && wbstate.is_null())
    );

    if str_casekind == CaseTitle {
        boundary = wbnext.unwrap_unchecked()(wbstate);
        Assert!(boundary == 0); /* start of text is always a boundary */
    }

    while srcoff < srclen {
        let u1len: c_int = utf8_mblen((src as *const c_uchar).add(srcoff));
        let u1: char32_t;
        let mut simple: char32_t = 0;
        let mut special: *const char32_t = null();
        let casemap_result: CaseMapResult;

        /* invalid UTF8 */
        if u1len < 0 || srcoff.wrapping_add(u1len as usize) > srclen {
            break;
        }

        u1 = utf8_to_unicode((src as *const c_uchar).add(srcoff));

        if str_casekind == CaseTitle {
            if srcoff == boundary {
                chr_casekind = if full { CaseTitle } else { CaseUpper };
                boundary = wbnext.unwrap_unchecked()(wbstate);
            } else {
                chr_casekind = CaseLower;
            }
        }

        casemap_result = casemap(
            u1,
            chr_casekind,
            full,
            src,
            srclen,
            srcoff,
            &raw mut simple,
            &raw mut special,
        );

        match casemap_result {
            CASEMAP_SELF => {
                /* no mapping; copy bytes from src */
                Assert!(simple == 0);
                Assert!(special.is_null());
                if result_len.wrapping_add(u1len as usize) <= dstsize {
                    memcpy(
                        dst.add(result_len) as *mut c_void,
                        src.add(srcoff) as *const c_void,
                        u1len as usize,
                    );
                }

                result_len = result_len.wrapping_add(u1len as usize);
            }
            CASEMAP_SIMPLE => {
                /* replace with single character */
                let u2: char32_t = simple;
                let u2len: char32_t = unicode_utf8len(u2) as char32_t;

                Assert!(special.is_null());
                if result_len.wrapping_add(u2len as usize) <= dstsize {
                    unicode_to_utf8(u2, (dst as *mut c_uchar).add(result_len));
                }

                result_len = result_len.wrapping_add(u2len as usize);
            }
            CASEMAP_SPECIAL => {
                /* replace with up to MAX_CASE_EXPANSION characters */
                Assert!(simple == 0);
                let mut i: c_int = 0;
                while i < MAX_CASE_EXPANSION && *special.offset(i as isize) != 0 {
                    let u2: char32_t = *special.offset(i as isize);
                    let u2len: usize = unicode_utf8len(u2) as usize;

                    if result_len.wrapping_add(u2len) <= dstsize {
                        unicode_to_utf8(u2, (dst as *mut c_uchar).add(result_len));
                    }

                    result_len = result_len.wrapping_add(u2len);
                    i += 1;
                }
            }
        }

        srcoff = srcoff.wrapping_add(u1len as usize);
    }

    if result_len < dstsize {
        *dst.add(result_len) = b'\0' as c_char;
    }

    result_len
}

/*
 * Check that the condition matches Final_Sigma, described in Unicode Table
 * 3-17. The character at the given offset must be directly preceded by a
 * Cased character, and must not be directly followed by a Cased character.
 *
 * Case_Ignorable characters are ignored. Neither beginning of string nor end
 * of string are considered Cased characters. NB: some characters may be both
 * Cased and Case_Ignorable, in which case they are ignored.
 */
unsafe fn check_final_sigma(str: *const c_uchar, len: usize, offset: usize) -> bool {
    let mut preceded_by_cased: bool = false;
    let mut followed_by_cased: bool = false;
    let mut curr: char32_t;
    let mut ulen: c_int;

    /* iterate backwards looking for preceding character */
    let mut i: usize = offset;
    while i > 0 {
        /* skip backwards through continuation bytes */
        i -= 1;
        if (*str.add(i) & 0xC0) == 0x80 {
            continue;
        }

        /* now at leading byte of previous sequence */
        Assert!((*str.add(i) & 0x80) == 0 || (*str.add(i) & 0xC0) == 0xC0);

        ulen = utf8_mblen(str.add(i));

        /* invalid UTF8 */
        if ulen < 0 || i.wrapping_add(ulen as usize) > len {
            return false;
        }

        curr = utf8_to_unicode(str.add(i));

        if !pg_u_prop_case_ignorable(curr) {
            preceded_by_cased = pg_u_prop_cased(curr);
            break;
        }
    }

    ulen = utf8_mblen(str.add(offset));

    /* iterate forward looking for following character */
    let mut i: usize = offset.wrapping_add(ulen as usize);
    while i < len {
        ulen = utf8_mblen(str.add(i));

        /* invalid UTF8 */
        if ulen < 0 || i.wrapping_add(ulen as usize) > len {
            return false;
        }

        curr = utf8_to_unicode(str.add(i));

        if !pg_u_prop_case_ignorable(curr) {
            followed_by_cased = pg_u_prop_cased(curr);
            break;
        }

        i = i.wrapping_add(ulen as usize);
    }

    preceded_by_cased && !followed_by_cased
}

/*
 * Unicode allows for special casing to be applied only under certain
 * circumstances. The only currently-supported condition is Final_Sigma.
 */
unsafe fn check_special_conditions(
    conditions: c_int,
    str: *const c_char,
    len: usize,
    offset: usize,
) -> bool {
    if conditions == 0 {
        return true;
    } else if conditions == PG_U_FINAL_SIGMA {
        return check_final_sigma(str as *const c_uchar, len, offset);
    }

    /* no other conditions supported */
    Assert!(false);
    false
}

/*
 * Map the given character to the requested case.
 *
 * If full is true, and a special case mapping is found and the conditions are
 * met, 'special' is set to the mapping result (which is an array of up to
 * MAX_CASE_EXPANSION characters) and CASEMAP_SPECIAL is returned.
 *
 * Otherwise, search for a simple mapping, and if found, set 'simple' to the
 * result and return CASEMAP_SIMPLE.
 *
 * If no mapping is found, return CASEMAP_SELF, and the caller should copy the
 * character without modification.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn casemap(
    u1: char32_t,
    casekind: CaseKind,
    full: bool,
    src: *const c_char,
    srclen: usize,
    srcoff: usize,
    simple: *mut char32_t,
    special: *mut *const char32_t,
) -> CaseMapResult {
    let idx: uint16;

    /* Fast path for codepoints < 0x80 */
    if u1 < 0x80 {
        /*
         * The first elements in all tables are reserved as 0 (as NULL). The
         * data starts at index 1, not 0.
         */
        *simple = *casekind_map.0[casekind as usize].add((u1 + 1) as usize);

        return CASEMAP_SIMPLE;
    }

    idx = case_index(u1);

    if idx == 0 {
        return CASEMAP_SELF;
    }

    if full
        && case_map_special[idx as usize] != 0
        && check_special_conditions(
            special_case[case_map_special[idx as usize] as usize].conditions as c_int,
            src,
            srclen,
            srcoff,
        )
    {
        *special =
            special_case[case_map_special[idx as usize] as usize].map[casekind as usize].as_ptr();
        return CASEMAP_SPECIAL;
    }

    *simple = *casekind_map.0[casekind as usize].add(idx as usize);

    CASEMAP_SIMPLE
}

/*
 * Find entry in simple case map.
 * If the entry does not exist, 0 will be returned.
 */
unsafe fn find_case_map(ucs: char32_t, map: *const char32_t) -> char32_t {
    /* Fast path for codepoints < 0x80 */
    if ucs < 0x80 {
        /* The first elements in all tables are reserved as 0 (as NULL). */
        return *map.add((ucs + 1) as usize);
    }
    *map.add(case_index(ucs) as usize)
}
