/*-----------------------------------------------------------------------
 *
 * PostgreSQL locale utilities for ICU
 *
 * Portions Copyright (c) 2002-2026, PostgreSQL Global Development Group
 *
 * src/backend/utils/adt/pg_locale_icu.rs
 *
 * Ported from pg_locale_icu.c.
 *
 *-----------------------------------------------------------------------
 */

#[cfg(USE_ICU)]
use core::ffi::c_char;
#[cfg(USE_ICU)]
use core::ffi::{c_int, c_void};
#[cfg(USE_ICU)]
use core::mem::{MaybeUninit, size_of};
#[cfg(USE_ICU)]
use core::ptr::null_mut;

#[cfg(USE_ICU)]
use pg_sys::libc::{strcat, strchr, strcmp, strcpy, strlen, strsep};
use pg_sys::*;

/*
 * The C includes <unicode/ucasemap.h>, <unicode/ucnv.h>, <unicode/ucol.h>
 * and <unicode/ustring.h> here, under #ifdef USE_ICU.  pg_sys binds them
 * (src/pg_sys/system_headers.h), and gives the ICU functions the names
 * written here.
 */

/*
 * ucol_strcollUTF8() was introduced in ICU 50, but it is buggy before ICU 53.
 * (see
 * <https://www.postgresql.org/message-id/flat/f1438ec6-22aa-4029-9a3b-26f79d330e72%40manitou-mail.org>)
 */
/*
 * #if U_ICU_VERSION_MAJOR_NUM >= 53
 * #define HAVE_UCOL_STRCOLLUTF8 1
 * #else
 * #undef HAVE_UCOL_STRCOLLUTF8
 * #endif
 *
 * A Rust cfg cannot test a number, so the choice is a constant, tested
 * where the C has #ifdef HAVE_UCOL_STRCOLLUTF8.  strncoll_icu_utf8() and
 * strcoll_icu_utf8() are compiled in either case: the ICU versions that
 * have no ucol_strcollUTF8() at all (before 50) cannot build this file.
 */
#[cfg(USE_ICU)]
const HAVE_UCOL_STRCOLLUTF8: bool = U_ICU_VERSION_MAJOR_NUM >= 53;

/*
 * Size of stack buffer to use for string transformations, used to avoid heap
 * allocations in typical cases. This should be large enough that most strings
 * will fit, but small enough that we feel comfortable putting it on the
 * stack.
 */
#[cfg_attr(not(USE_ICU), allow(dead_code))]
const TEXTBUFLEN: usize = 1024;

/*
 * extern pg_locale_t create_pg_locale_icu(Oid collid, MemoryContext context);
 * extern UCollator *pg_ucol_open(const char *loc_str);
 * extern char *get_collation_actual_version_icu(const char *collcollate);
 *
 * No header declares these three functions.  The C repeats the declarations
 * in pg_locale.c, their only caller, so there is nothing for pg_check_decl!
 * to check the definitions below against.
 */

#[cfg(USE_ICU)]
type ICU_Convert_Func = unsafe extern "C" fn(
    dest: *mut UChar,
    destCapacity: i32,
    src: *const UChar,
    srcLength: i32,
    locale: *const c_char,
    pErrorCode: *mut UErrorCode,
) -> i32;

/*
 * Converter object for converting between ICU's UChar strings and C strings
 * in database encoding.  Since the database encoding doesn't change, we only
 * need one of these per session.
 */
#[cfg(USE_ICU)]
static mut icu_converter: *mut UConverter = null_mut();

/*
 * XXX: many of the functions below rely on casts directly from pg_wchar to
 * UChar32, which is correct for the UTF-8 encoding, but not in general.
 */

/*
 * The functions from here to ctype_methods_icu_utf8 are static in C, and
 * are called only through the pointers in the method tables: hence the C
 * ABI.
 */

#[cfg(USE_ICU)]
#[allow(unused_variables)]
unsafe extern "C" fn toupper_icu(wc: pg_wchar, locale: pg_locale_t) -> pg_wchar {
    u_toupper(wc as UChar32) as pg_wchar
}

#[cfg(USE_ICU)]
#[allow(unused_variables)]
unsafe extern "C" fn tolower_icu(wc: pg_wchar, locale: pg_locale_t) -> pg_wchar {
    u_tolower(wc as UChar32) as pg_wchar
}

#[cfg(USE_ICU)]
static collate_methods_icu: collate_methods = collate_methods {
    strncoll: Some(strncoll_icu),
    strcoll: Some(strcoll_icu),
    strnxfrm: Some(strnxfrm_icu),
    strxfrm: Some(strxfrm_icu),
    strnxfrm_prefix: Some(strnxfrm_prefix_icu),
    strxfrm_prefix: Some(strxfrm_prefix_icu),
    strxfrm_is_safe: true,
};

#[cfg(USE_ICU)]
static collate_methods_icu_utf8: collate_methods = collate_methods {
    /* #ifdef HAVE_UCOL_STRCOLLUTF8 */
    strncoll: if HAVE_UCOL_STRCOLLUTF8 {
        Some(strncoll_icu_utf8)
    } else {
        Some(strncoll_icu)
    },
    strcoll: if HAVE_UCOL_STRCOLLUTF8 {
        Some(strcoll_icu_utf8)
    } else {
        Some(strcoll_icu)
    },
    strnxfrm: Some(strnxfrm_icu),
    strxfrm: Some(strxfrm_icu),
    strnxfrm_prefix: Some(strnxfrm_prefix_icu_utf8),
    strxfrm_prefix: Some(strxfrm_prefix_icu_utf8),
    strxfrm_is_safe: true,
};

#[cfg(USE_ICU)]
#[allow(unused_variables)]
unsafe extern "C" fn wc_isdigit_icu(wc: pg_wchar, locale: pg_locale_t) -> bool {
    u_isdigit(wc as UChar32) != 0
}

#[cfg(USE_ICU)]
#[allow(unused_variables)]
unsafe extern "C" fn wc_isalpha_icu(wc: pg_wchar, locale: pg_locale_t) -> bool {
    u_isalpha(wc as UChar32) != 0
}

#[cfg(USE_ICU)]
#[allow(unused_variables)]
unsafe extern "C" fn wc_isalnum_icu(wc: pg_wchar, locale: pg_locale_t) -> bool {
    u_isalnum(wc as UChar32) != 0
}

#[cfg(USE_ICU)]
#[allow(unused_variables)]
unsafe extern "C" fn wc_isupper_icu(wc: pg_wchar, locale: pg_locale_t) -> bool {
    u_isupper(wc as UChar32) != 0
}

#[cfg(USE_ICU)]
#[allow(unused_variables)]
unsafe extern "C" fn wc_islower_icu(wc: pg_wchar, locale: pg_locale_t) -> bool {
    u_islower(wc as UChar32) != 0
}

#[cfg(USE_ICU)]
#[allow(unused_variables)]
unsafe extern "C" fn wc_isgraph_icu(wc: pg_wchar, locale: pg_locale_t) -> bool {
    u_isgraph(wc as UChar32) != 0
}

#[cfg(USE_ICU)]
#[allow(unused_variables)]
unsafe extern "C" fn wc_isprint_icu(wc: pg_wchar, locale: pg_locale_t) -> bool {
    u_isprint(wc as UChar32) != 0
}

#[cfg(USE_ICU)]
#[allow(unused_variables)]
unsafe extern "C" fn wc_ispunct_icu(wc: pg_wchar, locale: pg_locale_t) -> bool {
    u_ispunct(wc as UChar32) != 0
}

#[cfg(USE_ICU)]
#[allow(unused_variables)]
unsafe extern "C" fn wc_isspace_icu(wc: pg_wchar, locale: pg_locale_t) -> bool {
    u_isspace(wc as UChar32) != 0
}

#[cfg(USE_ICU)]
#[allow(unused_variables)]
unsafe extern "C" fn wc_isxdigit_icu(wc: pg_wchar, locale: pg_locale_t) -> bool {
    u_isxdigit(wc as UChar32) != 0
}

#[cfg(USE_ICU)]
#[allow(unused_variables)]
unsafe extern "C" fn wc_iscased_icu(wc: pg_wchar, locale: pg_locale_t) -> bool {
    /*
     * For non-UTF8 encodings (single or multibyte), pg_wchar may not be a
     * codepoint, so we conservatively assume that any non-ASCII character
     * could be case-varying.
     */
    if wc > 127 as pg_wchar {
        return true;
    }

    u_hasBinaryProperty(wc as UChar32, UCHAR_CASED) != 0
}

#[cfg(USE_ICU)]
#[allow(unused_variables)]
unsafe extern "C" fn wc_iscased_icu_utf8(wc: pg_wchar, locale: pg_locale_t) -> bool {
    u_hasBinaryProperty(wc as UChar32, UCHAR_CASED) != 0
}

#[cfg(USE_ICU)]
static ctype_methods_icu: ctype_methods = ctype_methods {
    strlower: Some(strlower_icu),
    strtitle: Some(strtitle_icu),
    strupper: Some(strupper_icu),
    strfold: Some(strfold_icu),
    wc_isdigit: Some(wc_isdigit_icu),
    wc_isalpha: Some(wc_isalpha_icu),
    wc_isalnum: Some(wc_isalnum_icu),
    wc_isupper: Some(wc_isupper_icu),
    wc_islower: Some(wc_islower_icu),
    wc_isgraph: Some(wc_isgraph_icu),
    wc_isprint: Some(wc_isprint_icu),
    wc_ispunct: Some(wc_ispunct_icu),
    wc_isspace: Some(wc_isspace_icu),
    wc_isxdigit: Some(wc_isxdigit_icu),
    wc_iscased: Some(wc_iscased_icu),
    wc_toupper: Some(toupper_icu),
    wc_tolower: Some(tolower_icu),
};

#[cfg(USE_ICU)]
static ctype_methods_icu_utf8: ctype_methods = ctype_methods {
    strlower: Some(strlower_icu_utf8),
    strtitle: Some(strtitle_icu_utf8),
    strupper: Some(strupper_icu_utf8),
    strfold: Some(strfold_icu_utf8),
    wc_isdigit: Some(wc_isdigit_icu),
    wc_isalpha: Some(wc_isalpha_icu),
    wc_isalnum: Some(wc_isalnum_icu),
    wc_isupper: Some(wc_isupper_icu),
    wc_islower: Some(wc_islower_icu),
    wc_isgraph: Some(wc_isgraph_icu),
    wc_isprint: Some(wc_isprint_icu),
    wc_ispunct: Some(wc_ispunct_icu),
    wc_isspace: Some(wc_isspace_icu),
    wc_isxdigit: Some(wc_isxdigit_icu),
    wc_iscased: Some(wc_iscased_icu_utf8),
    wc_toupper: Some(toupper_icu),
    wc_tolower: Some(tolower_icu),
};

#[unsafe(no_mangle)]
#[cfg_attr(not(USE_ICU), allow(unused_variables))]
pub unsafe extern "C" fn create_pg_locale_icu(collid: Oid, context: MemoryContext) -> pg_locale_t {
    pg_func!(create_pg_locale_icu);
    #[cfg(USE_ICU)]
    {
        let deterministic: bool;
        let iculocstr: *const c_char;
        let mut icurules: *const c_char = null_mut();
        let collator: *mut UCollator;
        let result: pg_locale_t;

        if collid == DEFAULT_COLLATION_OID as Oid {
            let tp: HeapTuple;
            let mut datum: Datum;
            let mut isnull: bool = false;

            tp = SearchSysCache1(DATABASEOID, ObjectIdGetDatum(MyDatabaseId));
            if !HeapTupleIsValid(tp) {
                elog!(ERROR, "cache lookup failed for database %u", MyDatabaseId);
            }

            /* default database collation is always deterministic */
            deterministic = true;
            datum =
                SysCacheGetAttrNotNull(DATABASEOID, tp, Anum_pg_database_datlocale as AttrNumber);
            iculocstr = TextDatumGetCString(datum);
            datum = SysCacheGetAttr(
                DATABASEOID,
                tp,
                Anum_pg_database_daticurules as AttrNumber,
                &raw mut isnull,
            );
            if !isnull {
                icurules = TextDatumGetCString(datum);
            }

            ReleaseSysCache(tp);
        } else {
            let collform: Form_pg_collation;
            let tp: HeapTuple;
            let mut datum: Datum;
            let mut isnull: bool = false;

            tp = SearchSysCache1(COLLOID, ObjectIdGetDatum(collid));
            if !HeapTupleIsValid(tp) {
                elog!(ERROR, "cache lookup failed for collation %u", collid);
            }
            collform = GETSTRUCT(tp) as Form_pg_collation;
            deterministic = (*collform).collisdeterministic;
            datum = SysCacheGetAttrNotNull(COLLOID, tp, Anum_pg_collation_colllocale as AttrNumber);
            iculocstr = TextDatumGetCString(datum);
            datum = SysCacheGetAttr(
                COLLOID,
                tp,
                Anum_pg_collation_collicurules as AttrNumber,
                &raw mut isnull,
            );
            if !isnull {
                icurules = TextDatumGetCString(datum);
            }

            ReleaseSysCache(tp);
        }

        collator = make_icu_collator(iculocstr, icurules);

        result = MemoryContextAllocZero(context, size_of::<pg_locale_struct>()) as pg_locale_t;
        (*result).__bindgen_anon_1.icu.locale = MemoryContextStrdup(context, iculocstr);
        (*result).__bindgen_anon_1.icu.ucol = collator;
        (*result).deterministic = deterministic;
        (*result).collate_is_c = false;
        (*result).ctype_is_c = false;
        if GetDatabaseEncoding() == PG_UTF8 as c_int {
            (*result).__bindgen_anon_1.icu.ucasemap = pg_ucasemap_open(iculocstr);
            (*result).collate = &raw const collate_methods_icu_utf8;
            (*result).ctype = &raw const ctype_methods_icu_utf8;
        } else {
            (*result).collate = &raw const collate_methods_icu;
            (*result).ctype = &raw const ctype_methods_icu;
        }

        return result;
    }
    #[cfg(not(USE_ICU))]
    {
        /* could get here if a collation was created by a build with ICU */
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("ICU is not supported in this build")
        );

        /* return NULL; */
    }
}

/*
 * Check locale string and fix it if necessary. Returns a new palloc'd string.
 *
 * In ICU versions 54 and earlier, "und" is not a recognized spelling of the
 * root locale. If the first component of the locale is "und", replace with
 * "root" before opening.
 */
#[cfg(USE_ICU)]
unsafe fn fix_icu_locale_str(loc_str: *const c_char) -> *mut c_char {
    pg_func!(fix_icu_locale_str);
    /*
     * Must never open default collator, because it depends on the environment
     * and may change at any time. Should not happen, but check here to catch
     * bugs that might be hard to catch otherwise.
     *
     * NB: the default collator is not the same as the collator for the root
     * locale. The root locale may be specified as the empty string, "und", or
     * "root". The default collator is opened by passing NULL to ucol_open().
     */
    if loc_str.is_null() {
        elog!(ERROR, "opening default collator is not supported");
    }

    if U_ICU_VERSION_MAJOR_NUM < 55 {
        let mut lang: [c_char; ULOC_LANG_CAPACITY as usize] = [0; ULOC_LANG_CAPACITY as usize];
        let mut status: UErrorCode = U_ZERO_ERROR;

        uloc_getLanguage(
            loc_str,
            lang.as_mut_ptr(),
            ULOC_LANG_CAPACITY,
            &raw mut status,
        );
        if U_FAILURE(status) || status == U_STRING_NOT_TERMINATED_WARNING {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "could not get language from locale \"%s\": %s",
                    loc_str,
                    u_errorName(status)
                )
            );
        }

        if strcmp(lang.as_ptr(), c"und".as_ptr()) == 0 {
            let remainder: *const c_char = loc_str.add(strlen(c"und".as_ptr()));
            let fixed_str: *mut c_char;

            fixed_str = palloc(
                strlen(c"root".as_ptr())
                    .wrapping_add(strlen(remainder))
                    .wrapping_add(1),
            ) as *mut c_char;
            strcpy(fixed_str, c"root".as_ptr());
            strcat(fixed_str, remainder);

            return fixed_str;
        }
    }

    pstrdup(loc_str)
}

/*
 * Wrapper around ucol_open() to handle API differences for older ICU
 * versions.
 *
 * Ensure that no path leaks a UCollator.
 */
#[cfg(USE_ICU)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ucol_open(loc_str: *const c_char) -> *mut UCollator {
    pg_func!(pg_ucol_open);
    let collator: *mut UCollator;
    let mut status: UErrorCode;
    let fixed_str: *mut c_char;

    fixed_str = fix_icu_locale_str(loc_str);

    status = U_ZERO_ERROR;
    collator = ucol_open(fixed_str, &raw mut status);
    if U_FAILURE(status) {
        ereport!(
            ERROR,
            /* use original string for error report */
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "could not open collator for locale \"%s\": %s",
                loc_str,
                u_errorName(status)
            )
        );
    }

    if U_ICU_VERSION_MAJOR_NUM < 54 {
        status = U_ZERO_ERROR;
        icu_set_collation_attributes(collator, fixed_str, &raw mut status);

        /*
         * Pretend the error came from ucol_open(), for consistent error
         * message across ICU versions.
         */
        if U_FAILURE(status) || status == U_STRING_NOT_TERMINATED_WARNING {
            ucol_close(collator);
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "could not open collator for locale \"%s\": %s",
                    loc_str,
                    u_errorName(status)
                )
            );
        }
    }

    pfree(fixed_str as *mut c_void);

    collator
}

/*
 * Wrapper around ucasemap_open() to handle API differences for older ICU
 * versions.
 *
 * Additionally makes sure we get the right options for case folding.
 */
#[cfg(USE_ICU)]
unsafe fn pg_ucasemap_open(loc_str: *const c_char) -> *mut UCaseMap {
    pg_func!(pg_ucasemap_open);
    let mut status: UErrorCode = U_ZERO_ERROR;
    let casemap: *mut UCaseMap;
    let fixed_str: *mut c_char;

    fixed_str = fix_icu_locale_str(loc_str);

    casemap = ucasemap_open(
        fixed_str,
        foldcase_options(fixed_str) as u32,
        &raw mut status,
    );
    if U_FAILURE(status) {
        /* use original string for error report */
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "could not open casemap for locale \"%s\": %s",
                loc_str,
                u_errorName(status)
            )
        );
    }

    pfree(fixed_str as *mut c_void);

    casemap
}

/*
 * Create a UCollator with the given locale string and rules.
 *
 * Ensure that no path leaks a UCollator.
 */
#[cfg(USE_ICU)]
unsafe fn make_icu_collator(iculocstr: *const c_char, icurules: *const c_char) -> *mut UCollator {
    pg_func!(make_icu_collator);
    if icurules.is_null() {
        /* simple case without rules */
        return pg_ucol_open(iculocstr);
    } else {
        let collator_std_rules: *mut UCollator;
        let collator_all_rules: *mut UCollator;
        let std_rules: *const UChar;
        let mut my_rules: *mut UChar = null_mut();
        let all_rules: *mut UChar;
        let mut length: i32 = 0;
        let total: i32;
        let mut status: UErrorCode;

        /*
         * If rules are specified, we extract the rules of the standard
         * collation, add our own rules, and make a new collator with the
         * combined rules.
         */
        icu_to_uchar(&raw mut my_rules, icurules, strlen(icurules));

        collator_std_rules = pg_ucol_open(iculocstr);

        std_rules = ucol_getRules(collator_std_rules, &raw mut length);

        total = u_strlen(std_rules)
            .wrapping_add(u_strlen(my_rules))
            .wrapping_add(1);

        /* avoid leaking collator on OOM */
        all_rules = palloc_array_extended::<UChar>(total as Size, MCXT_ALLOC_NO_OOM);
        if all_rules.is_null() {
            ucol_close(collator_std_rules);
            ereport!(
                ERROR,
                errcode(ERRCODE_OUT_OF_MEMORY),
                errmsg!("out of memory")
            );
        }

        u_strcpy(all_rules, std_rules);
        u_strcat(all_rules, my_rules);

        ucol_close(collator_std_rules);

        status = U_ZERO_ERROR;
        collator_all_rules = ucol_openRules(
            all_rules,
            u_strlen(all_rules),
            UCOL_DEFAULT,
            UCOL_DEFAULT,
            null_mut(),
            &raw mut status,
        );
        if U_FAILURE(status) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "could not open collator for locale \"%s\" with rules \"%s\": %s",
                    iculocstr,
                    icurules,
                    u_errorName(status)
                )
            );
        }

        pfree(my_rules as *mut c_void);
        pfree(all_rules as *mut c_void);
        return collator_all_rules;
    }
}

#[cfg(USE_ICU)]
unsafe extern "C" fn strlower_icu(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    icu_convert_case(u_strToLower, dest, destsize, src, srclen, locale) as usize
}

#[cfg(USE_ICU)]
unsafe extern "C" fn strtitle_icu(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    icu_convert_case(u_strToTitle_default_BI, dest, destsize, src, srclen, locale) as usize
}

#[cfg(USE_ICU)]
unsafe extern "C" fn strupper_icu(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    icu_convert_case(u_strToUpper, dest, destsize, src, srclen, locale) as usize
}

#[cfg(USE_ICU)]
unsafe extern "C" fn strfold_icu(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    icu_convert_case(u_strFoldCase_default, dest, destsize, src, srclen, locale) as usize
}

#[cfg(USE_ICU)]
unsafe extern "C" fn strlower_icu_utf8(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    pg_func!(strlower_icu_utf8);
    let mut status: UErrorCode = U_ZERO_ERROR;
    let needed: i32;

    needed = ucasemap_utf8ToLower(
        (*locale).__bindgen_anon_1.icu.ucasemap,
        dest,
        destsize as i32,
        src,
        srclen as i32,
        &raw mut status,
    );
    if U_FAILURE(status) && status != U_BUFFER_OVERFLOW_ERROR {
        ereport!(
            ERROR,
            errmsg!("case conversion failed: %s", u_errorName(status))
        );
    }
    needed as usize
}

#[cfg(USE_ICU)]
unsafe extern "C" fn strtitle_icu_utf8(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    pg_func!(strtitle_icu_utf8);
    let mut status: UErrorCode = U_ZERO_ERROR;
    let needed: i32;

    needed = ucasemap_utf8ToTitle(
        (*locale).__bindgen_anon_1.icu.ucasemap,
        dest,
        destsize as i32,
        src,
        srclen as i32,
        &raw mut status,
    );
    if U_FAILURE(status) && status != U_BUFFER_OVERFLOW_ERROR {
        ereport!(
            ERROR,
            errmsg!("case conversion failed: %s", u_errorName(status))
        );
    }
    needed as usize
}

#[cfg(USE_ICU)]
unsafe extern "C" fn strupper_icu_utf8(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    pg_func!(strupper_icu_utf8);
    let mut status: UErrorCode = U_ZERO_ERROR;
    let needed: i32;

    needed = ucasemap_utf8ToUpper(
        (*locale).__bindgen_anon_1.icu.ucasemap,
        dest,
        destsize as i32,
        src,
        srclen as i32,
        &raw mut status,
    );
    if U_FAILURE(status) && status != U_BUFFER_OVERFLOW_ERROR {
        ereport!(
            ERROR,
            errmsg!("case conversion failed: %s", u_errorName(status))
        );
    }
    needed as usize
}

#[cfg(USE_ICU)]
unsafe extern "C" fn strfold_icu_utf8(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    pg_func!(strfold_icu_utf8);
    let mut status: UErrorCode = U_ZERO_ERROR;
    let needed: i32;

    needed = ucasemap_utf8FoldCase(
        (*locale).__bindgen_anon_1.icu.ucasemap,
        dest,
        destsize as i32,
        src,
        srclen as i32,
        &raw mut status,
    );
    if U_FAILURE(status) && status != U_BUFFER_OVERFLOW_ERROR {
        ereport!(
            ERROR,
            errmsg!("case conversion failed: %s", u_errorName(status))
        );
    }
    needed as usize
}

/*
 * strncoll_icu_utf8()
 *
 * Wrapper for ucol_strcollUTF8().
 */
/* #ifdef HAVE_UCOL_STRCOLLUTF8: see HAVE_UCOL_STRCOLLUTF8 above */
#[cfg(USE_ICU)]
unsafe extern "C" fn strncoll_icu_utf8(
    arg1: *const c_char,
    len1: usize,
    arg2: *const c_char,
    len2: usize,
    locale: pg_locale_t,
) -> c_int {
    pg_func!(strncoll_icu_utf8);
    let result: c_int;
    let mut status: UErrorCode;

    Assert!(GetDatabaseEncoding() == PG_UTF8 as c_int);

    status = U_ZERO_ERROR;
    result = ucol_strcollUTF8(
        (*locale).__bindgen_anon_1.icu.ucol,
        arg1,
        len1 as i32,
        arg2,
        len2 as i32,
        &raw mut status,
    ) as c_int;
    if U_FAILURE(status) {
        ereport!(ERROR, errmsg!("collation failed: %s", u_errorName(status)));
    }

    result
}

#[cfg(USE_ICU)]
unsafe extern "C" fn strcoll_icu_utf8(
    arg1: *const c_char,
    arg2: *const c_char,
    locale: pg_locale_t,
) -> c_int {
    pg_func!(strcoll_icu_utf8);
    let result: c_int;
    let mut status: UErrorCode;

    Assert!(GetDatabaseEncoding() == PG_UTF8 as c_int);

    status = U_ZERO_ERROR;
    result = ucol_strcollUTF8(
        (*locale).__bindgen_anon_1.icu.ucol,
        arg1,
        -1,
        arg2,
        -1,
        &raw mut status,
    ) as c_int;
    if U_FAILURE(status) {
        ereport!(ERROR, errmsg!("collation failed: %s", u_errorName(status)));
    }

    result
}
/* #endif */

#[cfg(USE_ICU)]
unsafe fn strnxfrm_icu_internal(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: isize,
    locale: pg_locale_t,
) -> usize {
    /* uninitialized in the C */
    let mut sbuf: [UChar; TEXTBUFLEN / size_of::<UChar>()] = [0; TEXTBUFLEN / size_of::<UChar>()];
    let mut uchar: *mut UChar = sbuf.as_mut_ptr();
    let mut ulen: i32;
    let mut result_bsize: Size;

    init_icu_converter();

    ulen = uchar_length(icu_converter, src, srclen as i32);

    /* lengthof() is a size_t, so the comparison is done in size_t */
    if ulen as usize >= sbuf.len() {
        uchar = palloc_array::<UChar>(ulen.wrapping_add(1) as Size);
    }

    ulen = uchar_convert(
        icu_converter,
        uchar,
        ulen.wrapping_add(1),
        src,
        srclen as i32,
    );

    result_bsize = ucol_getSortKey(
        (*locale).__bindgen_anon_1.icu.ucol,
        uchar,
        ulen,
        dest as *mut u8,
        destsize as i32,
    ) as Size;

    /*
     * ucol_getSortKey() counts the nul-terminator in the result length, but
     * this function should not.
     */
    Assert!(result_bsize > 0);
    result_bsize = result_bsize.wrapping_sub(1);

    if uchar != sbuf.as_mut_ptr() {
        pfree(uchar as *mut c_void);
    }

    /* if dest is defined, it should be nul-terminated */
    Assert!(result_bsize >= destsize || *dest.add(result_bsize) == 0);

    result_bsize
}

#[cfg(USE_ICU)]
unsafe extern "C" fn strnxfrm_icu(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    strnxfrm_icu_internal(dest, destsize, src, srclen as isize, locale)
}

#[cfg(USE_ICU)]
unsafe extern "C" fn strxfrm_icu(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    locale: pg_locale_t,
) -> usize {
    strnxfrm_icu_internal(dest, destsize, src, -1, locale)
}

#[cfg(USE_ICU)]
unsafe fn strnxfrm_prefix_icu_utf8_internal(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: isize,
    locale: pg_locale_t,
) -> usize {
    pg_func!(strnxfrm_prefix_icu_utf8_internal);
    let result: usize;
    let mut iter: MaybeUninit<UCharIterator> = MaybeUninit::uninit();
    let mut state: [u32; 2] = [0; 2];
    let mut status: UErrorCode;

    Assert!(GetDatabaseEncoding() == PG_UTF8 as c_int);

    uiter_setUTF8(iter.as_mut_ptr(), src, srclen as i32);
    /* state[0] = state[1] = 0; */
    state[1] = 0;
    state[0] = state[1]; /* won't need that again */
    status = U_ZERO_ERROR;
    result = ucol_nextSortKeyPart(
        (*locale).__bindgen_anon_1.icu.ucol,
        iter.as_mut_ptr(),
        state.as_mut_ptr(),
        dest as *mut u8,
        destsize as i32,
        &raw mut status,
    ) as usize;
    if U_FAILURE(status) {
        ereport!(
            ERROR,
            errmsg!("sort key generation failed: %s", u_errorName(status))
        );
    }

    result
}

#[cfg(USE_ICU)]
unsafe extern "C" fn strnxfrm_prefix_icu_utf8(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    strnxfrm_prefix_icu_utf8_internal(dest, destsize, src, srclen as isize, locale)
}

#[cfg(USE_ICU)]
unsafe extern "C" fn strxfrm_prefix_icu_utf8(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    locale: pg_locale_t,
) -> usize {
    strnxfrm_prefix_icu_utf8_internal(dest, destsize, src, -1, locale)
}

#[cfg(USE_ICU)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_collation_actual_version_icu(
    collcollate: *const c_char,
) -> *mut c_char {
    let collator: *mut UCollator;
    /* uninitialized in the C; ucol_getVersion() fills both */
    let mut versioninfo: UVersionInfo = [0; 4];
    let mut buf: [c_char; U_MAX_VERSION_STRING_LENGTH as usize] =
        [0; U_MAX_VERSION_STRING_LENGTH as usize];

    collator = pg_ucol_open(collcollate);

    ucol_getVersion(collator, versioninfo.as_mut_ptr());
    ucol_close(collator);

    u_versionToString(versioninfo.as_ptr(), buf.as_mut_ptr());
    pstrdup(buf.as_ptr())
}

/*
 * Convert a string in the database encoding into a string of UChars.
 *
 * The source string at buff is of length nbytes
 * (it needn't be nul-terminated)
 *
 * *buff_uchar receives a pointer to the palloc'd result string, and
 * the function's result is the number of UChars generated.
 *
 * The result string is nul-terminated, though most callers rely on the
 * result length instead.
 */
#[cfg(USE_ICU)]
unsafe fn icu_to_uchar(buff_uchar: *mut *mut UChar, buff: *const c_char, nbytes: usize) -> i32 {
    let mut len_uchar: i32;

    init_icu_converter();

    len_uchar = uchar_length(icu_converter, buff, nbytes as i32);

    *buff_uchar = palloc_array::<UChar>(len_uchar.wrapping_add(1) as Size);
    len_uchar = uchar_convert(
        icu_converter,
        *buff_uchar,
        len_uchar.wrapping_add(1),
        buff,
        nbytes as i32,
    );

    len_uchar
}

/*
 * Convert a string of UChars into the database encoding.
 *
 * The source string at buff_uchar is of length len_uchar (it needn't be
 * nul-terminated)
 *
 * If the result length is less than destsize, the NUL-terminated result is
 * stored in dest. Otherwise the contents of dest are undefined.
 */
#[cfg(USE_ICU)]
unsafe fn icu_from_uchar(
    dest: *mut c_char,
    destsize: usize,
    buff_uchar: *const UChar,
    len_uchar: i32,
) -> usize {
    pg_func!(icu_from_uchar);
    let mut status: UErrorCode;
    let mut len_result: i32;

    init_icu_converter();

    status = U_ZERO_ERROR;
    len_result = ucnv_fromUChars(
        icu_converter,
        null_mut(),
        0,
        buff_uchar,
        len_uchar,
        &raw mut status,
    );
    if U_FAILURE(status) && status != U_BUFFER_OVERFLOW_ERROR {
        ereport!(
            ERROR,
            errmsg!(
                "%s failed: %s",
                c"ucnv_fromUChars".as_ptr(),
                u_errorName(status)
            )
        );
    }

    /* the int sum is converted to size_t for the comparison */
    if len_result.wrapping_add(1) as usize > destsize {
        return len_result as usize;
    }

    status = U_ZERO_ERROR;
    len_result = ucnv_fromUChars(
        icu_converter,
        dest,
        len_result.wrapping_add(1),
        buff_uchar,
        len_uchar,
        &raw mut status,
    );
    if U_FAILURE(status) || status == U_STRING_NOT_TERMINATED_WARNING {
        ereport!(
            ERROR,
            errmsg!(
                "%s failed: %s",
                c"ucnv_fromUChars".as_ptr(),
                u_errorName(status)
            )
        );
    }

    len_result as usize
}

#[cfg(USE_ICU)]
unsafe fn convert_case_uchar(
    func: ICU_Convert_Func,
    mylocale: pg_locale_t,
    buff_dest: *mut *mut UChar,
    buff_source: *mut UChar,
    len_source: i32,
) -> i32 {
    pg_func!(convert_case_uchar);
    let mut status: UErrorCode;
    let mut len_dest: i32;

    len_dest = len_source; /* try first with same length */
    *buff_dest = palloc_array::<UChar>(len_dest as Size);
    status = U_ZERO_ERROR;
    len_dest = func(
        *buff_dest,
        len_dest,
        buff_source,
        len_source,
        (*mylocale).__bindgen_anon_1.icu.locale,
        &raw mut status,
    );
    if status == U_BUFFER_OVERFLOW_ERROR {
        /* try again with adjusted length */
        pfree(*buff_dest as *mut c_void);
        *buff_dest = palloc_array::<UChar>(len_dest as Size);
        status = U_ZERO_ERROR;
        len_dest = func(
            *buff_dest,
            len_dest,
            buff_source,
            len_source,
            (*mylocale).__bindgen_anon_1.icu.locale,
            &raw mut status,
        );
    }
    if U_FAILURE(status) {
        ereport!(
            ERROR,
            errmsg!("case conversion failed: %s", u_errorName(status))
        );
    }
    len_dest
}

#[cfg(USE_ICU)]
unsafe fn icu_convert_case(
    func: ICU_Convert_Func,
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> i32 {
    let len_uchar: i32;
    let len_conv: i32;
    let mut buff_uchar: *mut UChar = null_mut();
    let mut buff_conv: *mut UChar = null_mut();
    let result_len: usize;

    len_uchar = icu_to_uchar(&raw mut buff_uchar, src, srclen);
    len_conv = convert_case_uchar(func, locale, &raw mut buff_conv, buff_uchar, len_uchar);
    result_len = icu_from_uchar(dest, destsize, buff_conv, len_conv);
    pfree(buff_uchar as *mut c_void);
    pfree(buff_conv as *mut c_void);

    /* the size_t is converted to the int32_t the function returns */
    result_len as i32
}

#[cfg(USE_ICU)]
unsafe extern "C" fn u_strToTitle_default_BI(
    dest: *mut UChar,
    destCapacity: i32,
    src: *const UChar,
    srcLength: i32,
    locale: *const c_char,
    pErrorCode: *mut UErrorCode,
) -> i32 {
    u_strToTitle(
        dest,
        destCapacity,
        src,
        srcLength,
        null_mut(),
        locale,
        pErrorCode,
    )
}

#[cfg(USE_ICU)]
unsafe extern "C" fn u_strFoldCase_default(
    dest: *mut UChar,
    destCapacity: i32,
    src: *const UChar,
    srcLength: i32,
    locale: *const c_char,
    pErrorCode: *mut UErrorCode,
) -> i32 {
    u_strFoldCase(
        dest,
        destCapacity,
        src,
        srcLength,
        foldcase_options(locale) as u32,
        pErrorCode,
    )
}

/*
 * Return the correct u_strFoldCase() options for the given locale.
 *
 * Unlike the ICU APIs for lowercasing, titlecasing, and uppercasing, case
 * folding does not accept a locale. Instead it just supports a single option
 * relevant to Turkic languages 'az' and 'tr'; check for those languages.
 */
#[cfg(USE_ICU)]
unsafe fn foldcase_options(locale: *const c_char) -> i32 {
    let mut options: uint32 = U_FOLD_CASE_DEFAULT as uint32;
    let mut lang: [c_char; ULOC_LANG_CAPACITY as usize] = [0; ULOC_LANG_CAPACITY as usize];
    let mut status: UErrorCode = U_ZERO_ERROR;

    uloc_getLanguage(
        locale,
        lang.as_mut_ptr(),
        ULOC_LANG_CAPACITY,
        &raw mut status,
    );
    if U_SUCCESS(status) && status != U_STRING_NOT_TERMINATED_WARNING {
        /*
         * The option name is confusing, but it causes u_strFoldCase to use
         * the 'T' mappings, which are ignored for U_FOLD_CASE_DEFAULT.
         */
        if strcmp(lang.as_ptr(), c"tr".as_ptr()) == 0 || strcmp(lang.as_ptr(), c"az".as_ptr()) == 0
        {
            options = U_FOLD_CASE_EXCLUDE_SPECIAL_I as uint32;
        }
    }

    options as i32
}

/*
 * strncoll_icu
 *
 * Convert the arguments from the database encoding to UChar strings, then
 * call ucol_strcoll().
 *
 * When the database encoding is UTF-8, and ICU supports ucol_strcollUTF8(),
 * caller should call that instead.
 */
#[cfg(USE_ICU)]
unsafe fn strncoll_icu_internal(
    arg1: *const c_char,
    len1: isize,
    arg2: *const c_char,
    len2: isize,
    locale: pg_locale_t,
) -> c_int {
    /* uninitialized in the C */
    let mut sbuf: [UChar; TEXTBUFLEN / size_of::<UChar>()] = [0; TEXTBUFLEN / size_of::<UChar>()];
    let mut buf: *mut UChar = sbuf.as_mut_ptr();
    let mut ulen1: i32;
    let mut ulen2: i32;
    let bufsize: usize;
    let uchar1: *mut UChar;
    let uchar2: *mut UChar;
    let result: c_int;

    /* if encoding is UTF8, use more efficient strncoll_icu_utf8 */
    if HAVE_UCOL_STRCOLLUTF8 {
        Assert!(GetDatabaseEncoding() != PG_UTF8 as c_int);
    }

    init_icu_converter();

    ulen1 = uchar_length(icu_converter, arg1, len1 as i32);
    ulen2 = uchar_length(icu_converter, arg2, len2 as i32);

    /* ulen1+1 or ulen2+1 doesn't risk overflow, but summing them might */
    bufsize = add_size(ulen1.wrapping_add(1) as Size, ulen2.wrapping_add(1) as Size);
    if bufsize > sbuf.len() {
        buf = palloc_array::<UChar>(bufsize);
    }

    uchar1 = buf;
    uchar2 = buf.offset(ulen1 as isize).offset(1);

    ulen1 = uchar_convert(
        icu_converter,
        uchar1,
        ulen1.wrapping_add(1),
        arg1,
        len1 as i32,
    );
    ulen2 = uchar_convert(
        icu_converter,
        uchar2,
        ulen2.wrapping_add(1),
        arg2,
        len2 as i32,
    );

    result = ucol_strcoll(
        (*locale).__bindgen_anon_1.icu.ucol,
        uchar1,
        ulen1,
        uchar2,
        ulen2,
    ) as c_int;

    if buf != sbuf.as_mut_ptr() {
        pfree(buf as *mut c_void);
    }

    result
}

#[cfg(USE_ICU)]
unsafe extern "C" fn strncoll_icu(
    arg1: *const c_char,
    len1: usize,
    arg2: *const c_char,
    len2: usize,
    locale: pg_locale_t,
) -> c_int {
    strncoll_icu_internal(arg1, len1 as isize, arg2, len2 as isize, locale)
}

#[cfg(USE_ICU)]
unsafe extern "C" fn strcoll_icu(
    arg1: *const c_char,
    arg2: *const c_char,
    locale: pg_locale_t,
) -> c_int {
    strncoll_icu_internal(arg1, -1, arg2, -1, locale)
}

#[cfg(USE_ICU)]
unsafe fn strnxfrm_prefix_icu_internal(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: isize,
    locale: pg_locale_t,
) -> usize {
    pg_func!(strnxfrm_prefix_icu_internal);
    /* uninitialized in the C */
    let mut sbuf: [UChar; TEXTBUFLEN / size_of::<UChar>()] = [0; TEXTBUFLEN / size_of::<UChar>()];
    let mut uchar: *mut UChar = sbuf.as_mut_ptr();
    let mut iter: MaybeUninit<UCharIterator> = MaybeUninit::uninit();
    let mut state: [u32; 2] = [0; 2];
    let mut status: UErrorCode;
    let mut ulen: i32;
    let result_bsize: Size;

    /* if encoding is UTF8, use more efficient strnxfrm_prefix_icu_utf8 */
    Assert!(GetDatabaseEncoding() != PG_UTF8 as c_int);

    init_icu_converter();

    ulen = uchar_length(icu_converter, src, srclen as i32);

    /* lengthof() is a size_t, so the comparison is done in size_t */
    if ulen as usize >= sbuf.len() {
        uchar = palloc_array::<UChar>(ulen.wrapping_add(1) as Size);
    }

    ulen = uchar_convert(
        icu_converter,
        uchar,
        ulen.wrapping_add(1),
        src,
        srclen as i32,
    );

    uiter_setString(iter.as_mut_ptr(), uchar, ulen);
    /* state[0] = state[1] = 0; */
    state[1] = 0;
    state[0] = state[1]; /* won't need that again */
    status = U_ZERO_ERROR;
    result_bsize = ucol_nextSortKeyPart(
        (*locale).__bindgen_anon_1.icu.ucol,
        iter.as_mut_ptr(),
        state.as_mut_ptr(),
        dest as *mut u8,
        destsize as i32,
        &raw mut status,
    ) as Size;
    if U_FAILURE(status) {
        ereport!(
            ERROR,
            errmsg!("sort key generation failed: %s", u_errorName(status))
        );
    }

    if uchar != sbuf.as_mut_ptr() {
        pfree(uchar as *mut c_void);
    }

    result_bsize
}

#[cfg(USE_ICU)]
unsafe extern "C" fn strnxfrm_prefix_icu(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    strnxfrm_prefix_icu_internal(dest, destsize, src, srclen as isize, locale)
}

#[cfg(USE_ICU)]
unsafe extern "C" fn strxfrm_prefix_icu(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    locale: pg_locale_t,
) -> usize {
    strnxfrm_prefix_icu_internal(dest, destsize, src, -1, locale)
}

#[cfg(USE_ICU)]
unsafe fn init_icu_converter() {
    pg_func!(init_icu_converter);
    let icu_encoding_name: *const c_char;
    let mut status: UErrorCode;
    let conv: *mut UConverter;

    if !icu_converter.is_null() {
        return; /* already done */
    }

    icu_encoding_name = get_encoding_name_for_icu(GetDatabaseEncoding());
    if icu_encoding_name.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "encoding \"%s\" not supported by ICU",
                pg_encoding_to_char(GetDatabaseEncoding())
            )
        );
    }

    status = U_ZERO_ERROR;
    conv = ucnv_open(icu_encoding_name, &raw mut status);
    if U_FAILURE(status) {
        ereport!(
            ERROR,
            errmsg!(
                "could not open ICU converter for encoding \"%s\": %s",
                icu_encoding_name,
                u_errorName(status)
            )
        );
    }

    icu_converter = conv;
}

/*
 * Find length, in UChars, of given string if converted to UChar string.
 *
 * A length of -1 indicates that the input string is NUL-terminated.
 *
 * Note: given the assumption that the input string fits in MaxAllocSize,
 * the result cannot overflow int32_t.  But callers must be careful about
 * multiplying the result by sizeof(UChar).
 */
#[cfg(USE_ICU)]
unsafe fn uchar_length(converter: *mut UConverter, str: *const c_char, len: i32) -> i32 {
    pg_func!(uchar_length);
    let mut status: UErrorCode = U_ZERO_ERROR;
    let ulen: i32;

    ulen = ucnv_toUChars(converter, null_mut(), 0, str, len, &raw mut status);
    if U_FAILURE(status) && status != U_BUFFER_OVERFLOW_ERROR {
        ereport!(
            ERROR,
            errmsg!(
                "%s failed: %s",
                c"ucnv_toUChars".as_ptr(),
                u_errorName(status)
            )
        );
    }
    ulen
}

/*
 * Convert the given source string into a UChar string, stored in dest, and
 * return the length (in UChars).
 *
 * A srclen of -1 indicates that the input string is NUL-terminated.
 */
#[cfg(USE_ICU)]
unsafe fn uchar_convert(
    converter: *mut UConverter,
    dest: *mut UChar,
    destlen: i32,
    src: *const c_char,
    srclen: i32,
) -> i32 {
    pg_func!(uchar_convert);
    let mut status: UErrorCode = U_ZERO_ERROR;
    let ulen: i32;

    ulen = ucnv_toUChars(converter, dest, destlen, src, srclen, &raw mut status);
    if U_FAILURE(status) {
        ereport!(
            ERROR,
            errmsg!(
                "%s failed: %s",
                c"ucnv_toUChars".as_ptr(),
                u_errorName(status)
            )
        );
    }
    ulen
}

/*
 * Parse collation attributes from the given locale string and apply them to
 * the open collator.
 *
 * First, the locale string is canonicalized to an ICU format locale ID such
 * as "und@colStrength=primary;colCaseLevel=yes". Then, it parses and applies
 * the key-value arguments.
 *
 * Starting with ICU version 54, the attributes are processed automatically by
 * ucol_open(), so this is only necessary for emulating this behavior on older
 * versions.
 */
#[cfg(USE_ICU)]
#[allow(unused_assignments)] /* the C assigns len a second time and never reads it */
unsafe fn icu_set_collation_attributes(
    collator: *mut UCollator,
    loc: *const c_char,
    status: *mut UErrorCode,
) {
    let mut len: i32;
    let icu_locale_id: *mut c_char;
    let lower_str: *mut c_char;
    let mut str: *mut c_char;
    let mut token: *mut c_char;

    /*
     * The input locale may be a BCP 47 language tag, e.g.
     * "und-u-kc-ks-level1", which expresses the same attributes in a
     * different form. It will be converted to the equivalent ICU format
     * locale ID, e.g. "und@colcaselevel=yes;colstrength=primary", by
     * uloc_canonicalize().
     */
    *status = U_ZERO_ERROR;
    len = uloc_canonicalize(loc, null_mut(), 0, status);
    icu_locale_id = palloc(len.wrapping_add(1) as Size) as *mut c_char;
    *status = U_ZERO_ERROR;
    len = uloc_canonicalize(loc, icu_locale_id, len.wrapping_add(1), status);
    if U_FAILURE(*status) || *status == U_STRING_NOT_TERMINATED_WARNING {
        return;
    }

    lower_str = asc_tolower(icu_locale_id, strlen(icu_locale_id));

    pfree(icu_locale_id as *mut c_void);

    str = strchr(lower_str, b'@' as c_int);
    if str.is_null() {
        return;
    }
    str = str.add(1);

    loop {
        token = strsep(&raw mut str, c";".as_ptr());
        if token.is_null() {
            break;
        }
        let e: *mut c_char = strchr(token, b'=' as c_int);

        if !e.is_null() {
            let name: *mut c_char;
            let value: *mut c_char;
            let uattr: UColAttribute;
            let uvalue: UColAttributeValue;

            *status = U_ZERO_ERROR;

            *e = 0;
            name = token;
            value = e.add(1);

            /*
             * See attribute name and value lists in ICU i18n/coll.cpp
             */
            if strcmp(name, c"colstrength".as_ptr()) == 0 {
                uattr = UCOL_STRENGTH;
            } else if strcmp(name, c"colbackwards".as_ptr()) == 0 {
                uattr = UCOL_FRENCH_COLLATION;
            } else if strcmp(name, c"colcaselevel".as_ptr()) == 0 {
                uattr = UCOL_CASE_LEVEL;
            } else if strcmp(name, c"colcasefirst".as_ptr()) == 0 {
                uattr = UCOL_CASE_FIRST;
            } else if strcmp(name, c"colalternate".as_ptr()) == 0 {
                uattr = UCOL_ALTERNATE_HANDLING;
            } else if strcmp(name, c"colnormalization".as_ptr()) == 0 {
                uattr = UCOL_NORMALIZATION_MODE;
            } else if strcmp(name, c"colnumeric".as_ptr()) == 0 {
                uattr = UCOL_NUMERIC_COLLATION;
            } else {
                /* ignore if unknown */
                continue;
            }

            if strcmp(value, c"primary".as_ptr()) == 0 {
                uvalue = UCOL_PRIMARY;
            } else if strcmp(value, c"secondary".as_ptr()) == 0 {
                uvalue = UCOL_SECONDARY;
            } else if strcmp(value, c"tertiary".as_ptr()) == 0 {
                uvalue = UCOL_TERTIARY;
            } else if strcmp(value, c"quaternary".as_ptr()) == 0 {
                uvalue = UCOL_QUATERNARY;
            } else if strcmp(value, c"identical".as_ptr()) == 0 {
                uvalue = UCOL_IDENTICAL;
            } else if strcmp(value, c"no".as_ptr()) == 0 {
                uvalue = UCOL_OFF;
            } else if strcmp(value, c"yes".as_ptr()) == 0 {
                uvalue = UCOL_ON;
            } else if strcmp(value, c"shifted".as_ptr()) == 0 {
                uvalue = UCOL_SHIFTED;
            } else if strcmp(value, c"non-ignorable".as_ptr()) == 0 {
                uvalue = UCOL_NON_IGNORABLE;
            } else if strcmp(value, c"lower".as_ptr()) == 0 {
                uvalue = UCOL_LOWER_FIRST;
            } else if strcmp(value, c"upper".as_ptr()) == 0 {
                uvalue = UCOL_UPPER_FIRST;
            } else {
                *status = U_ILLEGAL_ARGUMENT_ERROR;
                break;
            }

            ucol_setAttribute(collator, uattr, uvalue, status);
        }
    }

    pfree(lower_str as *mut c_void);
}
