/*-----------------------------------------------------------------------
 *
 * PostgreSQL locale utilities for libc
 *
 * Portions Copyright (c) 2002-2026, PostgreSQL Global Development Group
 *
 * src/backend/utils/adt/pg_locale_libc.rs
 *
 * Ported from pg_locale_libc.c.
 *
 *-----------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::{
    ENOENT, INT_MAX, UCHAR_MAX, errno, isalnum_l, isalpha_l, isdigit_l, isgraph_l, islower_l,
    isprint_l, ispunct_l, isspace_l, isupper_l, iswalnum_l, iswalpha_l, iswdigit_l, iswgraph_l,
    iswlower_l, iswprint_l, iswpunct_l, iswspace_l, iswupper_l, iswxdigit_l, isxdigit_l, memcpy,
    strcmp, tolower_l, toupper_l, towlower_l, towupper_l,
};
use pg_sys::*;

pg_check_decl!(report_newlocale_failure(_));
pg_check_decl!(wchar2char(_, _, _, _));

/*
 * The C includes <limits.h> and <wctype.h> here, and <gnu/libc-version.h>
 * under #ifdef __GLIBC__ and <shlwapi.h> under #ifdef WIN32.  The C
 * library's declarations come from pg_sys: the bindings (SYSTEM_ALLOWLIST
 * and system_headers.h) and pg_sys::libc, which has the twins of the
 * <ctype.h> and <wctype.h> functions that the macOS SDK defines inline.
 *
 * #ifdef __GLIBC__ is written #[cfg(all(target_env = "gnu", not(windows)))]:
 * glibc defines __GLIBC__, and the one target_env "gnu" without glibc is
 * Windows with MinGW.  #ifdef WIN32 is #[cfg(windows)].
 *
 * pg_sys has no declarations of the Windows API (MultiByteToWideChar(),
 * _create_locale(), GetNLSVersionEx() and the rest) yet, so a Windows build
 * fails to compile in the #[cfg(windows)] code below until they are added.
 */

/*
 * For the libc provider, to provide as much functionality as possible on a
 * variety of platforms without going so far as to implement everything from
 * scratch, we use several implementation strategies depending on the
 * situation:
 *
 * 1. In C/POSIX collations, we use hard-wired code.  We can't depend on
 * the <ctype.h> functions since those will obey LC_CTYPE.  Note that these
 * collations don't give a fig about multibyte characters.
 *
 * 2. When working in UTF8 encoding, we use the <wctype.h> functions.
 * This assumes that every platform uses Unicode codepoints directly
 * as the wchar_t representation of Unicode.  On some platforms
 * wchar_t is only 16 bits wide, so we have to punt for codepoints > 0xFFFF.
 *
 * 3. In all other encodings, we use the <ctype.h> functions for pg_wchar
 * values up to 255, and punt for values above that.  This is 100% correct
 * only in single-byte encodings such as LATINn.  However, non-Unicode
 * multibyte encodings are mostly Far Eastern character sets for which the
 * properties being tested here aren't very relevant for higher code values
 * anyway.  The difficulty with using the <wctype.h> functions with
 * non-Unicode multibyte encodings is that we can have no certainty that
 * the platform's wchar_t representation matches what we do in pg_wchar
 * conversions.
 *
 * As a special case, in the "default" collation, (2) and (3) force ASCII
 * letters to follow ASCII upcase/downcase rules, while in a non-default
 * collation we just let the library functions do what they will.  The case
 * where this matters is treatment of I/i in Turkish, and the behavior is
 * meant to match the upper()/lower() SQL functions.
 *
 * NB: the coding here assumes pg_wchar is an unsigned type.
 */

/*
 * Size of stack buffer to use for string transformations, used to avoid heap
 * allocations in typical cases. This should be large enough that most strings
 * will fit, but small enough that we feel comfortable putting it on the
 * stack.
 */
const TEXTBUFLEN: c_int = 1024;

/*
 * extern pg_locale_t create_pg_locale_libc(Oid collid, MemoryContext context);
 * extern char *get_collation_actual_version_libc(const char *collcollate);
 *
 * No header declares these two functions.  The C repeats the declarations
 * above in pg_locale.c, their only caller, so there is nothing for
 * pg_check_decl! to check the definitions below against.
 */

/*
 * The functions from here to collate_methods_libc are static in C, and are
 * called only through the pointers in the method tables: hence the C ABI.
 */

unsafe extern "C" fn wc_isdigit_libc_sb(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if wc > UCHAR_MAX as pg_wchar {
        return false;
    }
    isdigit_l(wc as c_uchar as c_int, (*locale).__bindgen_anon_1.lt) != 0
}

unsafe extern "C" fn wc_isalpha_libc_sb(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if wc > UCHAR_MAX as pg_wchar {
        return false;
    }
    isalpha_l(wc as c_uchar as c_int, (*locale).__bindgen_anon_1.lt) != 0
}

unsafe extern "C" fn wc_isalnum_libc_sb(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if wc > UCHAR_MAX as pg_wchar {
        return false;
    }
    isalnum_l(wc as c_uchar as c_int, (*locale).__bindgen_anon_1.lt) != 0
}

unsafe extern "C" fn wc_isupper_libc_sb(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if wc > UCHAR_MAX as pg_wchar {
        return false;
    }
    isupper_l(wc as c_uchar as c_int, (*locale).__bindgen_anon_1.lt) != 0
}

unsafe extern "C" fn wc_islower_libc_sb(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if wc > UCHAR_MAX as pg_wchar {
        return false;
    }
    islower_l(wc as c_uchar as c_int, (*locale).__bindgen_anon_1.lt) != 0
}

unsafe extern "C" fn wc_isgraph_libc_sb(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if wc > UCHAR_MAX as pg_wchar {
        return false;
    }
    isgraph_l(wc as c_uchar as c_int, (*locale).__bindgen_anon_1.lt) != 0
}

unsafe extern "C" fn wc_isprint_libc_sb(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if wc > UCHAR_MAX as pg_wchar {
        return false;
    }
    isprint_l(wc as c_uchar as c_int, (*locale).__bindgen_anon_1.lt) != 0
}

unsafe extern "C" fn wc_ispunct_libc_sb(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if wc > UCHAR_MAX as pg_wchar {
        return false;
    }
    ispunct_l(wc as c_uchar as c_int, (*locale).__bindgen_anon_1.lt) != 0
}

unsafe extern "C" fn wc_isspace_libc_sb(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if wc > UCHAR_MAX as pg_wchar {
        return false;
    }
    isspace_l(wc as c_uchar as c_int, (*locale).__bindgen_anon_1.lt) != 0
}

unsafe extern "C" fn wc_isxdigit_libc_sb(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if wc > UCHAR_MAX as pg_wchar {
        return false;
    }
    /* #ifndef WIN32 */
    #[cfg(not(windows))]
    return isxdigit_l(wc as c_uchar as c_int, (*locale).__bindgen_anon_1.lt) != 0;
    /* #else */
    #[cfg(windows)]
    return _isxdigit_l(wc as c_uchar as c_int, (*locale).__bindgen_anon_1.lt) != 0;
    /* #endif */
}

unsafe extern "C" fn wc_iscased_libc_sb(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if wc > UCHAR_MAX as pg_wchar {
        return false;
    }
    isupper_l(wc as c_uchar as c_int, (*locale).__bindgen_anon_1.lt) != 0
        || islower_l(wc as c_uchar as c_int, (*locale).__bindgen_anon_1.lt) != 0
}

unsafe extern "C" fn wc_isdigit_libc_mb(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if size_of::<wchar_t>() < 4 && wc > 0xFFFF as pg_wchar {
        return false;
    }
    iswdigit_l(wc as wint_t, (*locale).__bindgen_anon_1.lt) != 0
}

unsafe extern "C" fn wc_isalpha_libc_mb(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if size_of::<wchar_t>() < 4 && wc > 0xFFFF as pg_wchar {
        return false;
    }
    iswalpha_l(wc as wint_t, (*locale).__bindgen_anon_1.lt) != 0
}

unsafe extern "C" fn wc_isalnum_libc_mb(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if size_of::<wchar_t>() < 4 && wc > 0xFFFF as pg_wchar {
        return false;
    }
    iswalnum_l(wc as wint_t, (*locale).__bindgen_anon_1.lt) != 0
}

unsafe extern "C" fn wc_isupper_libc_mb(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if size_of::<wchar_t>() < 4 && wc > 0xFFFF as pg_wchar {
        return false;
    }
    iswupper_l(wc as wint_t, (*locale).__bindgen_anon_1.lt) != 0
}

unsafe extern "C" fn wc_islower_libc_mb(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if size_of::<wchar_t>() < 4 && wc > 0xFFFF as pg_wchar {
        return false;
    }
    iswlower_l(wc as wint_t, (*locale).__bindgen_anon_1.lt) != 0
}

unsafe extern "C" fn wc_isgraph_libc_mb(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if size_of::<wchar_t>() < 4 && wc > 0xFFFF as pg_wchar {
        return false;
    }
    iswgraph_l(wc as wint_t, (*locale).__bindgen_anon_1.lt) != 0
}

unsafe extern "C" fn wc_isprint_libc_mb(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if size_of::<wchar_t>() < 4 && wc > 0xFFFF as pg_wchar {
        return false;
    }
    iswprint_l(wc as wint_t, (*locale).__bindgen_anon_1.lt) != 0
}

unsafe extern "C" fn wc_ispunct_libc_mb(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if size_of::<wchar_t>() < 4 && wc > 0xFFFF as pg_wchar {
        return false;
    }
    iswpunct_l(wc as wint_t, (*locale).__bindgen_anon_1.lt) != 0
}

unsafe extern "C" fn wc_isspace_libc_mb(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if size_of::<wchar_t>() < 4 && wc > 0xFFFF as pg_wchar {
        return false;
    }
    iswspace_l(wc as wint_t, (*locale).__bindgen_anon_1.lt) != 0
}

unsafe extern "C" fn wc_isxdigit_libc_mb(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if size_of::<wchar_t>() < 4 && wc > 0xFFFF as pg_wchar {
        return false;
    }
    /* #ifndef WIN32 */
    #[cfg(not(windows))]
    return iswxdigit_l(wc as wint_t, (*locale).__bindgen_anon_1.lt) != 0;
    /* #else */
    #[cfg(windows)]
    return _iswxdigit_l(wc as wint_t, (*locale).__bindgen_anon_1.lt) != 0;
    /* #endif */
}

unsafe extern "C" fn wc_iscased_libc_other_mb(wc: pg_wchar, locale: pg_locale_t) -> bool {
    /*
     * For non-UTF8 multibyte encodings, we conservatively assume that any
     * non-ASCII character could be case-varying.
     */
    if wc > 127 as pg_wchar {
        return true;
    }

    /* ASCII: pass directly to isupper_l()/islower_l() */
    isupper_l(wc as c_uchar as c_int, (*locale).__bindgen_anon_1.lt) != 0
        || islower_l(wc as c_uchar as c_int, (*locale).__bindgen_anon_1.lt) != 0
}

unsafe extern "C" fn wc_iscased_libc_utf8(wc: pg_wchar, locale: pg_locale_t) -> bool {
    /*
     * If sizeof(wchar_t) < 4 (that is, on Windows), then return false. This
     * is consistent with the behavior of strlower_libc_mb(): the UTF8 string
     * will be decoded into 16-bit wchar_t, so strlower_libc_mb() will never
     * deal with codepoints beyond 0xFFFF. It may deal with surrogate pairs,
     * but those characters map to themselves anyway.
     */
    if size_of::<wchar_t>() < 4 && wc > 0xFFFF as pg_wchar {
        return false;
    }

    /*
     * For UTF8, pg_wchar is a codepoint and we assume we can pass it directly
     * to iswupper_l()/iswlower_l().  Some C libraries case-map characters
     * that they do not classify as upper or lower, so also check the mapping,
     * which is what ILIKE uses.
     */
    iswupper_l(wc as wint_t, (*locale).__bindgen_anon_1.lt) != 0
        || iswlower_l(wc as wint_t, (*locale).__bindgen_anon_1.lt) != 0
        || towupper_l(wc as wint_t, (*locale).__bindgen_anon_1.lt) != wc as wint_t
        || towlower_l(wc as wint_t, (*locale).__bindgen_anon_1.lt) != wc as wint_t
}

unsafe extern "C" fn toupper_libc_sb(wc: pg_wchar, locale: pg_locale_t) -> pg_wchar {
    Assert!(GetDatabaseEncoding() != PG_UTF8 as c_int);

    /* force C behavior for ASCII characters, per comments above */
    if (*locale).is_default && wc <= 127 as pg_wchar {
        return pg_ascii_toupper(wc as c_uchar) as pg_wchar;
    } else if wc <= UCHAR_MAX as pg_wchar {
        return toupper_l(wc as c_uchar as c_int, (*locale).__bindgen_anon_1.lt) as pg_wchar;
    } else {
        return wc;
    }
}

unsafe extern "C" fn toupper_libc_mb(wc: pg_wchar, locale: pg_locale_t) -> pg_wchar {
    Assert!(GetDatabaseEncoding() == PG_UTF8 as c_int);

    /* force C behavior for ASCII characters, per comments above */
    if (*locale).is_default && wc <= 127 as pg_wchar {
        return pg_ascii_toupper(wc as c_uchar) as pg_wchar;
    } else if size_of::<wchar_t>() >= 4 || wc <= 0xFFFF as pg_wchar {
        return towupper_l(wc as wint_t, (*locale).__bindgen_anon_1.lt) as pg_wchar;
    } else {
        return wc;
    }
}

unsafe extern "C" fn tolower_libc_sb(wc: pg_wchar, locale: pg_locale_t) -> pg_wchar {
    Assert!(GetDatabaseEncoding() != PG_UTF8 as c_int);

    /* force C behavior for ASCII characters, per comments above */
    if (*locale).is_default && wc <= 127 as pg_wchar {
        return pg_ascii_tolower(wc as c_uchar) as pg_wchar;
    } else if wc <= UCHAR_MAX as pg_wchar {
        return tolower_l(wc as c_uchar as c_int, (*locale).__bindgen_anon_1.lt) as pg_wchar;
    } else {
        return wc;
    }
}

unsafe extern "C" fn tolower_libc_mb(wc: pg_wchar, locale: pg_locale_t) -> pg_wchar {
    Assert!(GetDatabaseEncoding() == PG_UTF8 as c_int);

    /* force C behavior for ASCII characters, per comments above */
    if (*locale).is_default && wc <= 127 as pg_wchar {
        return pg_ascii_tolower(wc as c_uchar) as pg_wchar;
    } else if size_of::<wchar_t>() >= 4 || wc <= 0xFFFF as pg_wchar {
        return towlower_l(wc as wint_t, (*locale).__bindgen_anon_1.lt) as pg_wchar;
    } else {
        return wc;
    }
}

static ctype_methods_libc_sb: ctype_methods = ctype_methods {
    strlower: Some(strlower_libc_sb),
    strtitle: Some(strtitle_libc_sb),
    strupper: Some(strupper_libc_sb),
    /* in libc, casefolding is the same as lowercasing */
    strfold: Some(strlower_libc_sb),
    wc_isdigit: Some(wc_isdigit_libc_sb),
    wc_isalpha: Some(wc_isalpha_libc_sb),
    wc_isalnum: Some(wc_isalnum_libc_sb),
    wc_isupper: Some(wc_isupper_libc_sb),
    wc_islower: Some(wc_islower_libc_sb),
    wc_isgraph: Some(wc_isgraph_libc_sb),
    wc_isprint: Some(wc_isprint_libc_sb),
    wc_ispunct: Some(wc_ispunct_libc_sb),
    wc_isspace: Some(wc_isspace_libc_sb),
    wc_isxdigit: Some(wc_isxdigit_libc_sb),
    wc_iscased: Some(wc_iscased_libc_sb),
    wc_toupper: Some(toupper_libc_sb),
    wc_tolower: Some(tolower_libc_sb),
};

/*
 * Non-UTF8 multibyte encodings use multibyte semantics for case mapping, but
 * single-byte semantics for pattern matching (except wc_iscased which needs
 * to be consistent with case mapping).
 */
static ctype_methods_libc_other_mb: ctype_methods = ctype_methods {
    strlower: Some(strlower_libc_mb),
    strtitle: Some(strtitle_libc_mb),
    strupper: Some(strupper_libc_mb),
    /* in libc, casefolding is the same as lowercasing */
    strfold: Some(strlower_libc_mb),
    wc_isdigit: Some(wc_isdigit_libc_sb),
    wc_isalpha: Some(wc_isalpha_libc_sb),
    wc_isalnum: Some(wc_isalnum_libc_sb),
    wc_isupper: Some(wc_isupper_libc_sb),
    wc_islower: Some(wc_islower_libc_sb),
    wc_isgraph: Some(wc_isgraph_libc_sb),
    wc_isprint: Some(wc_isprint_libc_sb),
    wc_ispunct: Some(wc_ispunct_libc_sb),
    wc_isspace: Some(wc_isspace_libc_sb),
    wc_isxdigit: Some(wc_isxdigit_libc_sb),
    wc_iscased: Some(wc_iscased_libc_other_mb),
    wc_toupper: Some(toupper_libc_sb),
    wc_tolower: Some(tolower_libc_sb),
};

static ctype_methods_libc_utf8: ctype_methods = ctype_methods {
    strlower: Some(strlower_libc_mb),
    strtitle: Some(strtitle_libc_mb),
    strupper: Some(strupper_libc_mb),
    /* in libc, casefolding is the same as lowercasing */
    strfold: Some(strlower_libc_mb),
    wc_isdigit: Some(wc_isdigit_libc_mb),
    wc_isalpha: Some(wc_isalpha_libc_mb),
    wc_isalnum: Some(wc_isalnum_libc_mb),
    wc_isupper: Some(wc_isupper_libc_mb),
    wc_islower: Some(wc_islower_libc_mb),
    wc_isgraph: Some(wc_isgraph_libc_mb),
    wc_isprint: Some(wc_isprint_libc_mb),
    wc_ispunct: Some(wc_ispunct_libc_mb),
    wc_isspace: Some(wc_isspace_libc_mb),
    wc_isxdigit: Some(wc_isxdigit_libc_mb),
    wc_iscased: Some(wc_iscased_libc_utf8),
    wc_toupper: Some(toupper_libc_mb),
    wc_tolower: Some(tolower_libc_mb),
};

static collate_methods_libc: collate_methods = collate_methods {
    strncoll: Some(strncoll_libc),
    strcoll: Some(strcoll_libc),
    strnxfrm: Some(strnxfrm_libc),
    strxfrm: Some(strxfrm_libc),
    strnxfrm_prefix: None,
    strxfrm_prefix: None,

    /*
     * Unfortunately, it seems that strxfrm() for non-C collations is broken
     * on many common platforms; testing of multiple versions of glibc reveals
     * that, for many locales, strcoll() and strxfrm() do not return
     * consistent results. While no other libc other than Cygwin has so far
     * been shown to have a problem, we take the conservative course of action
     * for right now and disable this categorically.  (Users who are certain
     * this isn't a problem on their system can define TRUST_STRXFRM.)
     */
    /* #ifdef TRUST_STRXFRM: true, #else false */
    strxfrm_is_safe: cfg!(TRUST_STRXFRM),
};

/* #ifdef WIN32 */
#[cfg(windows)]
static collate_methods_libc_win32_utf8: collate_methods = collate_methods {
    strncoll: Some(strncoll_libc_win32_utf8),
    strcoll: Some(strcoll_libc_win32_utf8),
    strnxfrm: Some(strnxfrm_libc),
    strxfrm: Some(strxfrm_libc),
    strnxfrm_prefix: None,
    /* not named in the C's initializer, so NULL */
    strxfrm_prefix: None,
    /* #ifdef TRUST_STRXFRM: true, #else false */
    strxfrm_is_safe: cfg!(TRUST_STRXFRM),
};
/* #endif */

unsafe extern "C" fn strlower_libc_sb(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    if srclen.wrapping_add(1) <= destsize {
        let loc: locale_t = (*locale).__bindgen_anon_1.lt;
        let mut p: *mut c_char;

        memcpy(dest as *mut c_void, src as *const c_void, srclen);
        *dest.add(srclen) = b'\0' as c_char;

        /*
         * Note: we assume that tolower_l() will not be so broken as to need
         * an isupper_l() guard test.  When using the default collation, we
         * apply the traditional Postgres behavior that forces ASCII-style
         * treatment of I/i, but in non-default collations you get exactly
         * what the collation says.
         */
        p = dest;
        while *p != 0 {
            if (*locale).is_default {
                if *p >= b'A' as c_char && *p <= b'Z' as c_char {
                    *p = (*p as c_int + (b'a' as c_int - b'A' as c_int)) as c_char;
                } else if IS_HIGHBIT_SET(*p) != 0 && isupper_l(*p as c_uchar as c_int, loc) != 0 {
                    *p = tolower_l(*p as c_uchar as c_int, loc) as c_char;
                }
            } else {
                *p = tolower_l(*p as c_uchar as c_int, loc) as c_char;
            }
            p = p.add(1);
        }
    }

    srclen
}

unsafe extern "C" fn strlower_libc_mb(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    pg_func!(strlower_libc_mb);
    let loc: locale_t = (*locale).__bindgen_anon_1.lt;
    let result_size: usize;
    let workspace: *mut wchar_t;
    let result: *mut c_char;
    let mut curr_char: usize;
    let max_size: usize;

    /* Overflow paranoia */
    if srclen.wrapping_add(1) > (INT_MAX as usize / size_of::<wchar_t>()) {
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory")
        );
    }

    /* Output workspace cannot have more codes than input bytes */
    workspace = palloc_array::<wchar_t>(srclen.wrapping_add(1));

    char2wchar(workspace, srclen.wrapping_add(1), src, srclen, loc);

    curr_char = 0;
    while *workspace.add(curr_char) != 0 {
        *workspace.add(curr_char) = towlower_l(*workspace.add(curr_char) as wint_t, loc) as wchar_t;
        curr_char += 1;
    }

    /*
     * Make result large enough; case change might change number of bytes
     */
    max_size = curr_char.wrapping_mul(pg_database_encoding_max_length() as usize);
    result = palloc(max_size.wrapping_add(1)) as *mut c_char;

    result_size = wchar2char(result, workspace, max_size.wrapping_add(1), loc);

    if destsize >= result_size.wrapping_add(1) {
        memcpy(dest as *mut c_void, result as *const c_void, result_size);
        *dest.add(result_size) = b'\0' as c_char;
    }

    pfree(workspace as *mut c_void);
    pfree(result as *mut c_void);

    result_size
}

unsafe extern "C" fn strtitle_libc_sb(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    if srclen.wrapping_add(1) <= destsize {
        let loc: locale_t = (*locale).__bindgen_anon_1.lt;
        let mut wasalnum: c_int = false as c_int;
        let mut p: *mut c_char;

        memcpy(dest as *mut c_void, src as *const c_void, srclen);
        *dest.add(srclen) = b'\0' as c_char;

        /*
         * Note: we assume that toupper_l()/tolower_l() will not be so broken
         * as to need guard tests.  When using the default collation, we apply
         * the traditional Postgres behavior that forces ASCII-style treatment
         * of I/i, but in non-default collations you get exactly what the
         * collation says.
         */
        p = dest;
        while *p != 0 {
            if (*locale).is_default {
                if wasalnum != 0 {
                    if *p >= b'A' as c_char && *p <= b'Z' as c_char {
                        *p = (*p as c_int + (b'a' as c_int - b'A' as c_int)) as c_char;
                    } else if IS_HIGHBIT_SET(*p) != 0 && isupper_l(*p as c_uchar as c_int, loc) != 0
                    {
                        *p = tolower_l(*p as c_uchar as c_int, loc) as c_char;
                    }
                } else {
                    if *p >= b'a' as c_char && *p <= b'z' as c_char {
                        *p = (*p as c_int - (b'a' as c_int - b'A' as c_int)) as c_char;
                    } else if IS_HIGHBIT_SET(*p) != 0 && islower_l(*p as c_uchar as c_int, loc) != 0
                    {
                        *p = toupper_l(*p as c_uchar as c_int, loc) as c_char;
                    }
                }
            } else {
                if wasalnum != 0 {
                    *p = tolower_l(*p as c_uchar as c_int, loc) as c_char;
                } else {
                    *p = toupper_l(*p as c_uchar as c_int, loc) as c_char;
                }
            }
            wasalnum = isalnum_l(*p as c_uchar as c_int, loc);
            p = p.add(1);
        }
    }

    srclen
}

unsafe extern "C" fn strtitle_libc_mb(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    pg_func!(strtitle_libc_mb);
    let loc: locale_t = (*locale).__bindgen_anon_1.lt;
    let mut wasalnum: c_int = false as c_int;
    let result_size: usize;
    let workspace: *mut wchar_t;
    let result: *mut c_char;
    let mut curr_char: usize;
    let max_size: usize;

    /* Overflow paranoia */
    if srclen.wrapping_add(1) > (INT_MAX as usize / size_of::<wchar_t>()) {
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory")
        );
    }

    /* Output workspace cannot have more codes than input bytes */
    workspace = palloc_array::<wchar_t>(srclen.wrapping_add(1));

    char2wchar(workspace, srclen.wrapping_add(1), src, srclen, loc);

    curr_char = 0;
    while *workspace.add(curr_char) != 0 {
        if wasalnum != 0 {
            *workspace.add(curr_char) =
                towlower_l(*workspace.add(curr_char) as wint_t, loc) as wchar_t;
        } else {
            *workspace.add(curr_char) =
                towupper_l(*workspace.add(curr_char) as wint_t, loc) as wchar_t;
        }
        wasalnum = iswalnum_l(*workspace.add(curr_char) as wint_t, loc);
        curr_char += 1;
    }

    /*
     * Make result large enough; case change might change number of bytes
     */
    max_size = curr_char.wrapping_mul(pg_database_encoding_max_length() as usize);
    result = palloc(max_size.wrapping_add(1)) as *mut c_char;

    result_size = wchar2char(result, workspace, max_size.wrapping_add(1), loc);

    if destsize >= result_size.wrapping_add(1) {
        memcpy(dest as *mut c_void, result as *const c_void, result_size);
        *dest.add(result_size) = b'\0' as c_char;
    }

    pfree(workspace as *mut c_void);
    pfree(result as *mut c_void);

    result_size
}

unsafe extern "C" fn strupper_libc_sb(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    if srclen.wrapping_add(1) <= destsize {
        let loc: locale_t = (*locale).__bindgen_anon_1.lt;
        let mut p: *mut c_char;

        memcpy(dest as *mut c_void, src as *const c_void, srclen);
        *dest.add(srclen) = b'\0' as c_char;

        /*
         * Note: we assume that toupper_l() will not be so broken as to need
         * an islower_l() guard test.  When using the default collation, we
         * apply the traditional Postgres behavior that forces ASCII-style
         * treatment of I/i, but in non-default collations you get exactly
         * what the collation says.
         */
        p = dest;
        while *p != 0 {
            if (*locale).is_default {
                if *p >= b'a' as c_char && *p <= b'z' as c_char {
                    *p = (*p as c_int - (b'a' as c_int - b'A' as c_int)) as c_char;
                } else if IS_HIGHBIT_SET(*p) != 0 && islower_l(*p as c_uchar as c_int, loc) != 0 {
                    *p = toupper_l(*p as c_uchar as c_int, loc) as c_char;
                }
            } else {
                *p = toupper_l(*p as c_uchar as c_int, loc) as c_char;
            }
            p = p.add(1);
        }
    }

    srclen
}

unsafe extern "C" fn strupper_libc_mb(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    pg_func!(strupper_libc_mb);
    let loc: locale_t = (*locale).__bindgen_anon_1.lt;
    let result_size: usize;
    let workspace: *mut wchar_t;
    let result: *mut c_char;
    let mut curr_char: usize;
    let max_size: usize;

    /* Overflow paranoia */
    if srclen.wrapping_add(1) > (INT_MAX as usize / size_of::<wchar_t>()) {
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory")
        );
    }

    /* Output workspace cannot have more codes than input bytes */
    workspace = palloc_array::<wchar_t>(srclen.wrapping_add(1));

    char2wchar(workspace, srclen.wrapping_add(1), src, srclen, loc);

    curr_char = 0;
    while *workspace.add(curr_char) != 0 {
        *workspace.add(curr_char) = towupper_l(*workspace.add(curr_char) as wint_t, loc) as wchar_t;
        curr_char += 1;
    }

    /*
     * Make result large enough; case change might change number of bytes
     */
    max_size = curr_char.wrapping_mul(pg_database_encoding_max_length() as usize);
    result = palloc(max_size.wrapping_add(1)) as *mut c_char;

    result_size = wchar2char(result, workspace, max_size.wrapping_add(1), loc);

    if destsize >= result_size.wrapping_add(1) {
        memcpy(dest as *mut c_void, result as *const c_void, result_size);
        *dest.add(result_size) = b'\0' as c_char;
    }

    pfree(workspace as *mut c_void);
    pfree(result as *mut c_void);

    result_size
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn create_pg_locale_libc(collid: Oid, context: MemoryContext) -> pg_locale_t {
    pg_func!(create_pg_locale_libc);
    let collate: *const c_char;
    let ctype: *const c_char;
    let loc: locale_t;
    let result: pg_locale_t;

    if collid == DEFAULT_COLLATION_OID as Oid {
        let tp: HeapTuple;
        let mut datum: Datum;

        tp = SearchSysCache1(DATABASEOID, ObjectIdGetDatum(MyDatabaseId));
        if !HeapTupleIsValid(tp) {
            elog!(ERROR, "cache lookup failed for database %u", MyDatabaseId);
        }
        datum = SysCacheGetAttrNotNull(DATABASEOID, tp, Anum_pg_database_datcollate as AttrNumber);
        collate = TextDatumGetCString(datum);
        datum = SysCacheGetAttrNotNull(DATABASEOID, tp, Anum_pg_database_datctype as AttrNumber);
        ctype = TextDatumGetCString(datum);

        ReleaseSysCache(tp);
    } else {
        let tp: HeapTuple;
        let mut datum: Datum;

        tp = SearchSysCache1(COLLOID, ObjectIdGetDatum(collid));
        if !HeapTupleIsValid(tp) {
            elog!(ERROR, "cache lookup failed for collation %u", collid);
        }

        datum = SysCacheGetAttrNotNull(COLLOID, tp, Anum_pg_collation_collcollate as AttrNumber);
        collate = TextDatumGetCString(datum);
        datum = SysCacheGetAttrNotNull(COLLOID, tp, Anum_pg_collation_collctype as AttrNumber);
        ctype = TextDatumGetCString(datum);

        ReleaseSysCache(tp);
    }

    loc = make_libc_collator(collate, ctype);

    result = MemoryContextAllocZero(context, size_of::<pg_locale_struct>()) as pg_locale_t;
    (*result).deterministic = true;
    (*result).collate_is_c =
        (strcmp(collate, c"C".as_ptr()) == 0) || (strcmp(collate, c"POSIX".as_ptr()) == 0);
    (*result).ctype_is_c =
        (strcmp(ctype, c"C".as_ptr()) == 0) || (strcmp(ctype, c"POSIX".as_ptr()) == 0);
    (*result).__bindgen_anon_1.lt = loc;
    if !(*result).collate_is_c {
        /* #ifdef WIN32 */
        #[cfg(windows)]
        if GetDatabaseEncoding() == PG_UTF8 as c_int {
            (*result).collate = &raw const collate_methods_libc_win32_utf8;
        } else {
            (*result).collate = &raw const collate_methods_libc;
        }
        /* #else: the else branch alone */
        #[cfg(not(windows))]
        {
            (*result).collate = &raw const collate_methods_libc;
        }
        /* #endif */
    }
    if !(*result).ctype_is_c {
        if GetDatabaseEncoding() == PG_UTF8 as c_int {
            (*result).ctype = &raw const ctype_methods_libc_utf8;
        } else if pg_database_encoding_max_length() > 1 {
            (*result).ctype = &raw const ctype_methods_libc_other_mb;
        } else {
            (*result).ctype = &raw const ctype_methods_libc_sb;
        }
    }

    result
}

/*
 * Create a locale_t with the given collation and ctype.
 *
 * The "C" and "POSIX" locales are not actually handled by libc, so return
 * NULL.
 *
 * Ensure that no path leaks a locale_t.
 */
unsafe fn make_libc_collator(collate: *const c_char, ctype: *const c_char) -> locale_t {
    pg_func!(make_libc_collator);
    let mut loc: locale_t = null_mut();

    if strcmp(collate, ctype) == 0 {
        if strcmp(ctype, c"C".as_ptr()) != 0 && strcmp(ctype, c"POSIX".as_ptr()) != 0 {
            /* Normal case where they're the same */
            *errno() = 0;
            /* #ifndef WIN32 */
            #[cfg(not(windows))]
            {
                loc = newlocale(LC_COLLATE_MASK | LC_CTYPE_MASK, collate, null_mut());
            }
            /* #else */
            #[cfg(windows)]
            {
                loc = _create_locale(LC_ALL, collate);
            }
            /* #endif */
            if loc.is_null() {
                report_newlocale_failure(collate);
            }
        }
    } else {
        /* #ifndef WIN32 */
        #[cfg(not(windows))]
        {
            /* We need two newlocale() steps */
            let mut loc1: locale_t = null_mut();

            if strcmp(collate, c"C".as_ptr()) != 0 && strcmp(collate, c"POSIX".as_ptr()) != 0 {
                *errno() = 0;
                loc1 = newlocale(LC_COLLATE_MASK, collate, null_mut());
                if loc1.is_null() {
                    report_newlocale_failure(collate);
                }
            }

            if strcmp(ctype, c"C".as_ptr()) != 0 && strcmp(ctype, c"POSIX".as_ptr()) != 0 {
                *errno() = 0;
                loc = newlocale(LC_CTYPE_MASK, ctype, loc1);
                if loc.is_null() {
                    if !loc1.is_null() {
                        freelocale(loc1);
                    }
                    report_newlocale_failure(ctype);
                }
            } else {
                loc = loc1;
            }
        }
        /* #else */
        #[cfg(windows)]
        {
            /*
             * XXX The _create_locale() API doesn't appear to support this. Could
             * perhaps be worked around by changing pg_locale_t to contain two
             * separate fields.
             */
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "collations with different collate and ctype values are not supported on this platform"
                )
            );
        }
        /* #endif */
    }

    loc
}

/*
 * strncoll_libc
 *
 * NUL-terminate arguments and pass to strcoll_l().
 */
unsafe extern "C" fn strncoll_libc(
    arg1: *const c_char,
    len1: usize,
    arg2: *const c_char,
    len2: usize,
    locale: pg_locale_t,
) -> c_int {
    /* uninitialized in the C */
    let mut sbuf: [c_char; TEXTBUFLEN as usize] = [0; TEXTBUFLEN as usize];
    let mut buf: *mut c_char = sbuf.as_mut_ptr();
    let bufsize1: usize = len1.wrapping_add(1);
    let bufsize2: usize = len2.wrapping_add(1);
    let buf1: *mut c_char;
    let buf2: *mut c_char;
    let arg1n: *const c_char;
    let arg2n: *const c_char;
    let result: c_int;

    if bufsize1.wrapping_add(bufsize2) > TEXTBUFLEN as usize {
        buf = palloc(bufsize1.wrapping_add(bufsize2)) as *mut c_char;
    }

    buf1 = buf;
    buf2 = buf.add(bufsize1);

    memcpy(buf1 as *mut c_void, arg1 as *const c_void, len1);
    *buf1.add(len1) = b'\0' as c_char;
    arg1n = buf1;

    memcpy(buf2 as *mut c_void, arg2 as *const c_void, len2);
    *buf2.add(len2) = b'\0' as c_char;
    arg2n = buf2;

    result = strcoll_l(arg1n, arg2n, (*locale).__bindgen_anon_1.lt);

    if buf != sbuf.as_mut_ptr() {
        pfree(buf as *mut c_void);
    }

    result
}

/*
 * strcoll_libc
 */
unsafe extern "C" fn strcoll_libc(
    arg1: *const c_char,
    arg2: *const c_char,
    locale: pg_locale_t,
) -> c_int {
    strcoll_l(arg1, arg2, (*locale).__bindgen_anon_1.lt)
}

/*
 * strnxfrm_libc
 *
 * NUL-terminate src and pass to strxfrm_l().
 *
 * NB: it's possible for this function to return a different size needed for
 * two calls with the same input string. If destsize is too small to hold the
 * result, strxfrm() may return the upper bound of the size needed rather than
 * the exact size needed.
 */
unsafe extern "C" fn strnxfrm_libc(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    /* uninitialized in the C */
    let mut sbuf: [c_char; TEXTBUFLEN as usize] = [0; TEXTBUFLEN as usize];
    let mut buf: *mut c_char = sbuf.as_mut_ptr();
    let bufsize: usize = srclen.wrapping_add(1);
    let result: usize;

    if bufsize > TEXTBUFLEN as usize {
        buf = palloc(bufsize) as *mut c_char;
    }

    /* nul-terminate argument */
    memcpy(buf as *mut c_void, src as *const c_void, srclen);
    *buf.add(srclen) = b'\0' as c_char;

    result = strxfrm_l(dest, buf, destsize, (*locale).__bindgen_anon_1.lt);

    if buf != sbuf.as_mut_ptr() {
        pfree(buf as *mut c_void);
    }

    /* if dest is defined, it should be nul-terminated */
    Assert!(result >= destsize || *dest.add(result) == b'\0' as c_char);

    result
}

/*
 * strxfrm_libc
 *
 * NB: it's possible for this function to return a different size needed for
 * two calls with the same input string. If destsize is too small to hold the
 * result, strxfrm() may return the upper bound of the size needed rather than
 * the exact size needed.
 */
unsafe extern "C" fn strxfrm_libc(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    locale: pg_locale_t,
) -> usize {
    strxfrm_l(dest, src, destsize, (*locale).__bindgen_anon_1.lt)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_collation_actual_version_libc(
    collcollate: *const c_char,
) -> *mut c_char {
    pg_func!(get_collation_actual_version_libc);
    /* assigned only on the platforms that have a branch below */
    #[allow(unused_mut)]
    let mut collversion: *mut c_char = null_mut();

    if pg_strcasecmp(c"C".as_ptr(), collcollate) != 0
        && pg_strncasecmp(c"C.".as_ptr(), collcollate, 2) != 0
        && pg_strcasecmp(c"POSIX".as_ptr(), collcollate) != 0
    {
        /* #if defined(__GLIBC__) */
        #[cfg(all(target_env = "gnu", not(windows)))]
        {
            /* Use the glibc version because we don't have anything better. */
            collversion = pstrdup(gnu_get_libc_version());
        }
        /*
         * #elif defined(LC_VERSION_MASK)
         *
         * LC_VERSION_MASK is a macro of FreeBSD's <xlocale/_locale.h>.
         * pg_sys has no declarations of it or of querylocale() yet, so a
         * FreeBSD build fails to compile here until they are added.
         */
        #[cfg(all(not(all(target_env = "gnu", not(windows))), target_os = "freebsd"))]
        {
            let loc: locale_t;

            /* Look up FreeBSD collation version. */
            loc = newlocale(LC_COLLATE_MASK, collcollate, null_mut());
            if !loc.is_null() {
                collversion = pstrdup(querylocale(LC_COLLATE_MASK | LC_VERSION_MASK, loc));
                freelocale(loc);
            } else {
                ereport!(ERROR, errmsg!("could not load locale \"%s\"", collcollate));
            }
        }
        /* #elif defined(WIN32) */
        #[cfg(all(
            not(all(target_env = "gnu", not(windows))),
            not(target_os = "freebsd"),
            windows
        ))]
        {
            /*
             * If we are targeting Windows Vista and above, we can ask for a name
             * given a collation name (earlier versions required a location code
             * that we don't have).
             */
            let mut version: NLSVERSIONINFOEX = NLSVERSIONINFOEX {
                dwNLSVersionInfoSize: size_of::<NLSVERSIONINFOEX>() as DWORD,
                ..core::mem::zeroed()
            };
            let mut wide_collcollate: [WCHAR; LOCALE_NAME_MAX_LENGTH as usize] =
                [0; LOCALE_NAME_MAX_LENGTH as usize];

            MultiByteToWideChar(
                CP_ACP,
                0,
                collcollate,
                -1,
                wide_collcollate.as_mut_ptr(),
                LOCALE_NAME_MAX_LENGTH as c_int,
            );
            if GetNLSVersionEx(COMPARE_STRING, wide_collcollate.as_ptr(), &raw mut version) == 0 {
                /*
                 * GetNLSVersionEx() wants a language tag such as "en-US", not a
                 * locale name like "English_United States.1252".  Until those
                 * values can be prevented from entering the system, or 100%
                 * reliably converted to the more useful tag format, tolerate the
                 * resulting error and report that we have no version data.
                 */
                if GetLastError() == ERROR_INVALID_PARAMETER {
                    return null_mut();
                }

                ereport!(
                    ERROR,
                    errmsg!(
                        "could not get collation version for locale \"%s\": error code %lu",
                        collcollate,
                        GetLastError() as core::ffi::c_ulong
                    )
                );
            }
            collversion = psprintf!(
                "%lu.%lu,%lu.%lu",
                ((version.dwNLSVersion >> 8) & 0xFFFF) as core::ffi::c_ulong,
                (version.dwNLSVersion & 0xFF) as core::ffi::c_ulong,
                ((version.dwDefinedVersion >> 8) & 0xFFFF) as core::ffi::c_ulong,
                (version.dwDefinedVersion & 0xFF) as core::ffi::c_ulong
            );
        }
        /* #endif */
    }

    collversion
}

/*
 * strncoll_libc_win32_utf8
 *
 * Win32 does not have UTF-8. Convert UTF8 arguments to wide characters and
 * invoke wcscoll_l().
 */
/* #ifdef WIN32 */
#[cfg(windows)]
unsafe extern "C" fn strncoll_libc_win32_utf8(
    arg1: *const c_char,
    len1: usize,
    arg2: *const c_char,
    len2: usize,
    locale: pg_locale_t,
) -> c_int {
    pg_func!(strncoll_libc_win32_utf8);
    /* uninitialized in the C */
    let mut sbuf: [c_char; TEXTBUFLEN as usize] = [0; TEXTBUFLEN as usize];
    let mut buf: *mut c_char = sbuf.as_mut_ptr();
    let a1p: *mut c_char;
    let a2p: *mut c_char;
    let a1len: usize;
    let a2len: usize;
    let buflen: usize;
    let mut r: c_int;
    let result: c_int;

    Assert!(GetDatabaseEncoding() == PG_UTF8 as c_int);

    /*
     * In a 32-bit build, twice the input length can overflow size_t, so we
     * must be careful.
     */
    a1len = add_size(add_size(len1, len1), 2);
    a2len = add_size(add_size(len2, len2), 2);
    buflen = add_size(a1len, a2len);

    if buflen > TEXTBUFLEN as usize {
        buf = palloc(buflen) as *mut c_char;
    }

    a1p = buf;
    a2p = buf.add(a1len);

    /* API does not work for zero-length input */
    if len1 == 0 {
        r = 0;
    } else {
        r = MultiByteToWideChar(
            CP_UTF8,
            0,
            arg1,
            len1 as c_int,
            a1p as LPWSTR,
            (a1len / 2) as c_int,
        );
        if r == 0 {
            ereport!(
                ERROR,
                errmsg!(
                    "could not convert string to UTF-16: error code %lu",
                    GetLastError() as core::ffi::c_ulong
                )
            );
        }
    }
    *(a1p as LPWSTR).offset(r as isize) = 0;

    if len2 == 0 {
        r = 0;
    } else {
        r = MultiByteToWideChar(
            CP_UTF8,
            0,
            arg2,
            len2 as c_int,
            a2p as LPWSTR,
            (a2len / 2) as c_int,
        );
        if r == 0 {
            ereport!(
                ERROR,
                errmsg!(
                    "could not convert string to UTF-16: error code %lu",
                    GetLastError() as core::ffi::c_ulong
                )
            );
        }
    }
    *(a2p as LPWSTR).offset(r as isize) = 0;

    *errno() = 0;
    result = wcscoll_l(a1p as LPWSTR, a2p as LPWSTR, (*locale).__bindgen_anon_1.lt);
    if result == 2147483647 {
        /* _NLSCMPERROR; missing from mingw headers */
        ereport!(ERROR, errmsg!("could not compare Unicode strings: %m"));
    }

    if buf != sbuf.as_mut_ptr() {
        pfree(buf as *mut c_void);
    }

    result
}

#[cfg(windows)]
unsafe extern "C" fn strcoll_libc_win32_utf8(
    arg1: *const c_char,
    arg2: *const c_char,
    locale: pg_locale_t,
) -> c_int {
    let len1: usize = pg_sys::libc::strlen(arg1);
    let len2: usize = pg_sys::libc::strlen(arg2);

    strncoll_libc_win32_utf8(arg1, len1, arg2, len2, locale)
}
/* #endif (WIN32) */

/* simple subroutine for reporting errors from newlocale() */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn report_newlocale_failure(localename: *const c_char) {
    pg_func!(report_newlocale_failure);
    let save_errno: c_int;

    /*
     * Windows doesn't provide any useful error indication from
     * _create_locale(), and BSD-derived platforms don't seem to feel they
     * need to set errno either (even though POSIX is pretty clear that
     * newlocale should do so).  So, if errno hasn't been set, assume ENOENT
     * is what to report.
     */
    if *errno() == 0 {
        *errno() = ENOENT;
    }

    /*
     * ENOENT means "no such locale", not "no such file", so clarify that
     * errno with an errdetail message.
     */
    save_errno = *errno(); /* auxiliary funcs might change errno */
    ereport!(
        ERROR,
        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
        errmsg!("could not create locale \"%s\": %m", localename),
        if save_errno == ENOENT {
            errdetail!(
                "The operating system could not find any locale data for the locale name \"%s\".",
                localename
            )
        } else {
            0
        }
    );
}

/*
 * POSIX doesn't define _l-variants of these functions, but several systems
 * have them.  We provide our own replacements here.
 */
/* #ifndef HAVE_MBSTOWCS_L */
#[cfg(not(HAVE_MBSTOWCS_L))]
unsafe fn mbstowcs_l(dest: *mut wchar_t, src: *const c_char, n: usize, loc: locale_t) -> usize {
    /* #ifdef WIN32 */
    #[cfg(windows)]
    {
        return _mbstowcs_l(dest, src, n, loc);
    }
    /* #else */
    #[cfg(not(windows))]
    {
        let result: usize;
        let save_locale: locale_t = uselocale(loc);

        result = mbstowcs(dest, src, n);
        uselocale(save_locale);
        return result;
    }
    /* #endif */
}
/* #endif */
/* #ifndef HAVE_WCSTOMBS_L */
#[cfg(not(HAVE_WCSTOMBS_L))]
unsafe fn wcstombs_l(dest: *mut c_char, src: *const wchar_t, n: usize, loc: locale_t) -> usize {
    /* #ifdef WIN32 */
    #[cfg(windows)]
    {
        return _wcstombs_l(dest, src, n, loc);
    }
    /* #else */
    #[cfg(not(windows))]
    {
        let result: usize;
        let save_locale: locale_t = uselocale(loc);

        result = wcstombs(dest, src, n);
        uselocale(save_locale);
        return result;
    }
    /* #endif */
}
/* #endif */

/*
 * These functions convert from/to libc's wchar_t, *not* pg_wchar.
 * Therefore we keep them here rather than with the mbutils code.
 */

/*
 * wchar2char --- convert wide characters to multibyte format
 *
 * This has the same API as the standard wcstombs_l() function; in particular,
 * tolen is the maximum number of bytes to store at *to, and *from must be
 * zero-terminated.  The output will be zero-terminated iff there is room.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wchar2char(
    to: *mut c_char,
    from: *const wchar_t,
    tolen: usize,
    loc: locale_t,
) -> usize {
    /* reassigned only in the WIN32 code */
    #[cfg(windows)]
    let mut result: usize;
    #[cfg(not(windows))]
    let result: usize;

    if tolen == 0 {
        return 0;
    }

    /* #ifdef WIN32 */
    /*
     * On Windows, the "Unicode" locales assume UTF16 not UTF8 encoding, and
     * for some reason mbstowcs and wcstombs won't do this for us, so we use
     * MultiByteToWideChar().
     */
    #[cfg(windows)]
    if GetDatabaseEncoding() == PG_UTF8 as c_int {
        result = WideCharToMultiByte(
            CP_UTF8,
            0,
            from,
            -1,
            to,
            tolen as c_int,
            null_mut(),
            null_mut(),
        ) as usize;
        /* A zero return is failure */
        /* result is a size_t: "result <= 0" holds only for zero */
        if result == 0 {
            result = -1i32 as usize;
        } else {
            Assert!(result <= tolen);
            /* Microsoft counts the zero terminator in the result */
            result = result.wrapping_sub(1);
        }
    } else if loc.is_null() {
        /* Use wcstombs directly for the default locale */
        result = wcstombs(to, from, tolen);
    } else {
        /* Use wcstombs_l for nondefault locales */
        result = wcstombs_l(to, from, tolen, loc);
    }
    /* #else: the two branches below alone */
    #[cfg(not(windows))]
    if loc.is_null() {
        /* Use wcstombs directly for the default locale */
        result = wcstombs(to, from, tolen);
    } else {
        /* Use wcstombs_l for nondefault locales */
        result = wcstombs_l(to, from, tolen, loc);
    }
    /* #endif (WIN32) */

    result
}

/*
 * char2wchar --- convert multibyte characters to wide characters
 *
 * This has almost the API of mbstowcs_l(), except that *from need not be
 * null-terminated; instead, the number of input bytes is specified as
 * fromlen.  Also, we ereport() rather than returning -1 for invalid
 * input encoding.  tolen is the maximum number of wchar_t's to store at *to.
 * The output will be zero-terminated iff there is room.
 */
unsafe fn char2wchar(
    to: *mut wchar_t,
    tolen: usize,
    from: *const c_char,
    fromlen: usize,
    loc: locale_t,
) -> usize {
    pg_func!(char2wchar);
    /* reassigned only in the WIN32 code */
    #[cfg(windows)]
    let mut result: usize;
    #[cfg(not(windows))]
    let result: usize;

    if tolen == 0 {
        return 0;
    }

    /* #ifdef WIN32 */
    /* See WIN32 "Unicode" comment above */
    #[cfg(windows)]
    if GetDatabaseEncoding() == PG_UTF8 as c_int {
        /* Win32 API does not work for zero-length input */
        if fromlen == 0 {
            result = 0;
        } else {
            result = MultiByteToWideChar(
                CP_UTF8,
                0,
                from,
                fromlen as c_int,
                to,
                tolen.wrapping_sub(1) as c_int,
            ) as usize;
            /* A zero return is failure */
            if result == 0 {
                result = -1i32 as usize;
            }
        }

        if result != -1i32 as usize {
            Assert!(result < tolen);
            /* Append trailing null wchar (MultiByteToWideChar() does not) */
            *to.add(result) = 0;
        }
    } else {
        /* mbstowcs requires ending '\0' */
        let str: *mut c_char = pnstrdup(from, fromlen);

        if loc.is_null() {
            /* Use mbstowcs directly for the default locale */
            result = mbstowcs(to, str, tolen);
        } else {
            /* Use mbstowcs_l for nondefault locales */
            result = mbstowcs_l(to, str, tolen, loc);
        }

        pfree(str as *mut c_void);
    }
    /* #else: the block below alone */
    #[cfg(not(windows))]
    {
        /* mbstowcs requires ending '\0' */
        let str: *mut c_char = pnstrdup(from, fromlen);

        if loc.is_null() {
            /* Use mbstowcs directly for the default locale */
            result = mbstowcs(to, str, tolen);
        } else {
            /* Use mbstowcs_l for nondefault locales */
            result = mbstowcs_l(to, str, tolen, loc);
        }

        pfree(str as *mut c_void);
    }
    /* #endif (WIN32) */

    if result == -1i32 as usize {
        /*
         * Invalid multibyte character encountered.  We try to give a useful
         * error message by letting pg_verifymbstr check the string.  But it's
         * possible that the string is OK to us, and not OK to mbstowcs ---
         * this suggests that the LC_CTYPE locale is different from the
         * database encoding.  Give a generic error message if pg_verifymbstr
         * can't find anything wrong.
         */
        pg_verifymbstr(from, fromlen as c_int, false); /* might not return */
        /* but if it does ... */
        ereport!(
            ERROR,
            errcode(ERRCODE_CHARACTER_NOT_IN_REPERTOIRE),
            errmsg!("invalid multibyte character for locale"),
            errhint!(
                "The server's LC_CTYPE locale is probably incompatible with the database encoding."
            )
        );
    }

    result
}
