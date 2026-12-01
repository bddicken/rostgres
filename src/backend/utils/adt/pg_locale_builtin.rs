/*-----------------------------------------------------------------------
 *
 * PostgreSQL locale utilities for builtin provider
 *
 * Portions Copyright (c) 2002-2026, PostgreSQL Global Development Group
 *
 * src/backend/utils/adt/pg_locale_builtin.rs
 *
 * Ported from pg_locale_builtin.c.
 *
 *-----------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_void};
use core::mem::size_of;

use pg_sys::libc::strcmp;
use pg_sys::*;

/*
 * extern pg_locale_t create_pg_locale_builtin(Oid collid,
 * 											MemoryContext context);
 * extern char *get_collation_actual_version_builtin(const char *collcollate);
 *
 * No header declares these two functions.  The C repeats the declarations
 * above in pg_locale.c, their only caller, so there is nothing for
 * pg_check_decl! to check the definitions below against.
 */

#[repr(C)]
struct WordBoundaryState {
    str: *const c_char,
    len: usize,
    offset: usize,
    posix: bool,
    init: bool,
    prev_alnum: bool,
}

/*
 * In UTF-8, pg_wchar is guaranteed to be the code point value.
 */
#[inline(always)]
unsafe fn to_char32(wc: pg_wchar) -> char32_t {
    Assert!(GetDatabaseEncoding() == PG_UTF8 as c_int);
    wc as char32_t
}

#[inline(always)]
unsafe fn to_pg_wchar(c32: char32_t) -> pg_wchar {
    Assert!(GetDatabaseEncoding() == PG_UTF8 as c_int);
    c32 as pg_wchar
}

/*
 * Simple word boundary iterator that draws boundaries each time the result of
 * pg_u_isalnum() changes.
 */
unsafe extern "C" fn initcap_wbnext(state: *mut c_void) -> usize {
    let wbstate: *mut WordBoundaryState = state as *mut WordBoundaryState;

    while (*wbstate).offset < (*wbstate).len {
        let ulen: c_int = pg_utf_mblen(((*wbstate).str as *const c_uchar).add((*wbstate).offset));
        let u: char32_t;
        let curr_alnum: bool;
        let prev_offset: usize = (*wbstate).offset;

        /* invalid UTF8 */
        if (*wbstate).offset.wrapping_add(ulen as usize) > (*wbstate).len {
            (*wbstate).init = true;
            (*wbstate).offset = (*wbstate).len;
            return prev_offset;
        }

        u = utf8_to_unicode(((*wbstate).str as *const c_uchar).add((*wbstate).offset));
        curr_alnum = pg_u_isalnum(u, (*wbstate).posix);

        if !(*wbstate).init || curr_alnum != (*wbstate).prev_alnum {
            (*wbstate).init = true;
            (*wbstate).offset = (*wbstate).offset.wrapping_add(ulen as usize);
            (*wbstate).prev_alnum = curr_alnum;
            return prev_offset;
        }

        (*wbstate).offset = (*wbstate).offset.wrapping_add(ulen as usize);
    }

    (*wbstate).len
}

/*
 * The functions from here to ctype_methods_builtin are static in C, and
 * are called only through the pointers in that table: hence the C ABI.
 */

unsafe extern "C" fn strlower_builtin(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    unicode_strlower(
        dest,
        destsize,
        src,
        srclen,
        (*locale).__bindgen_anon_1.builtin.casemap_full,
    )
}

unsafe extern "C" fn strtitle_builtin(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    let mut wbstate: WordBoundaryState = WordBoundaryState {
        str: src,
        len: srclen,
        offset: 0,
        posix: !(*locale).__bindgen_anon_1.builtin.casemap_full,
        init: false,
        prev_alnum: false,
    };

    unicode_strtitle(
        dest,
        destsize,
        src,
        srclen,
        (*locale).__bindgen_anon_1.builtin.casemap_full,
        Some(initcap_wbnext),
        (&raw mut wbstate) as *mut c_void,
    )
}

unsafe extern "C" fn strupper_builtin(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    unicode_strupper(
        dest,
        destsize,
        src,
        srclen,
        (*locale).__bindgen_anon_1.builtin.casemap_full,
    )
}

unsafe extern "C" fn strfold_builtin(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    unicode_strfold(
        dest,
        destsize,
        src,
        srclen,
        (*locale).__bindgen_anon_1.builtin.casemap_full,
    )
}

unsafe extern "C" fn wc_isdigit_builtin(wc: pg_wchar, locale: pg_locale_t) -> bool {
    pg_u_isdigit(
        to_char32(wc),
        !(*locale).__bindgen_anon_1.builtin.casemap_full,
    )
}

#[allow(unused_variables)]
unsafe extern "C" fn wc_isalpha_builtin(wc: pg_wchar, locale: pg_locale_t) -> bool {
    pg_u_isalpha(to_char32(wc))
}

unsafe extern "C" fn wc_isalnum_builtin(wc: pg_wchar, locale: pg_locale_t) -> bool {
    pg_u_isalnum(
        to_char32(wc),
        !(*locale).__bindgen_anon_1.builtin.casemap_full,
    )
}

#[allow(unused_variables)]
unsafe extern "C" fn wc_isupper_builtin(wc: pg_wchar, locale: pg_locale_t) -> bool {
    pg_u_isupper(to_char32(wc))
}

#[allow(unused_variables)]
unsafe extern "C" fn wc_islower_builtin(wc: pg_wchar, locale: pg_locale_t) -> bool {
    pg_u_islower(to_char32(wc))
}

#[allow(unused_variables)]
unsafe extern "C" fn wc_isgraph_builtin(wc: pg_wchar, locale: pg_locale_t) -> bool {
    pg_u_isgraph(to_char32(wc))
}

#[allow(unused_variables)]
unsafe extern "C" fn wc_isprint_builtin(wc: pg_wchar, locale: pg_locale_t) -> bool {
    pg_u_isprint(to_char32(wc))
}

unsafe extern "C" fn wc_ispunct_builtin(wc: pg_wchar, locale: pg_locale_t) -> bool {
    pg_u_ispunct(
        to_char32(wc),
        !(*locale).__bindgen_anon_1.builtin.casemap_full,
    )
}

#[allow(unused_variables)]
unsafe extern "C" fn wc_isspace_builtin(wc: pg_wchar, locale: pg_locale_t) -> bool {
    pg_u_isspace(to_char32(wc))
}

unsafe extern "C" fn wc_isxdigit_builtin(wc: pg_wchar, locale: pg_locale_t) -> bool {
    pg_u_isxdigit(
        to_char32(wc),
        !(*locale).__bindgen_anon_1.builtin.casemap_full,
    )
}

#[allow(unused_variables)]
unsafe extern "C" fn wc_iscased_builtin(wc: pg_wchar, locale: pg_locale_t) -> bool {
    pg_u_prop_cased(to_char32(wc))
}

#[allow(unused_variables)]
unsafe extern "C" fn wc_toupper_builtin(wc: pg_wchar, locale: pg_locale_t) -> pg_wchar {
    to_pg_wchar(unicode_uppercase_simple(to_char32(wc)))
}

#[allow(unused_variables)]
unsafe extern "C" fn wc_tolower_builtin(wc: pg_wchar, locale: pg_locale_t) -> pg_wchar {
    to_pg_wchar(unicode_lowercase_simple(to_char32(wc)))
}

static ctype_methods_builtin: ctype_methods = ctype_methods {
    strlower: Some(strlower_builtin),
    strtitle: Some(strtitle_builtin),
    strupper: Some(strupper_builtin),
    strfold: Some(strfold_builtin),
    wc_isdigit: Some(wc_isdigit_builtin),
    wc_isalpha: Some(wc_isalpha_builtin),
    wc_isalnum: Some(wc_isalnum_builtin),
    wc_isupper: Some(wc_isupper_builtin),
    wc_islower: Some(wc_islower_builtin),
    wc_isgraph: Some(wc_isgraph_builtin),
    wc_isprint: Some(wc_isprint_builtin),
    wc_ispunct: Some(wc_ispunct_builtin),
    wc_isspace: Some(wc_isspace_builtin),
    wc_isxdigit: Some(wc_isxdigit_builtin),
    wc_iscased: Some(wc_iscased_builtin),
    wc_tolower: Some(wc_tolower_builtin),
    wc_toupper: Some(wc_toupper_builtin),
};

#[unsafe(no_mangle)]
pub unsafe extern "C" fn create_pg_locale_builtin(
    collid: Oid,
    context: MemoryContext,
) -> pg_locale_t {
    pg_func!(create_pg_locale_builtin);
    let locstr: *const c_char;
    let result: pg_locale_t;

    if collid == DEFAULT_COLLATION_OID as Oid {
        let tp: HeapTuple;
        let datum: Datum;

        tp = SearchSysCache1(DATABASEOID, ObjectIdGetDatum(MyDatabaseId));
        if !HeapTupleIsValid(tp) {
            elog!(ERROR, "cache lookup failed for database %u", MyDatabaseId);
        }
        datum = SysCacheGetAttrNotNull(DATABASEOID, tp, Anum_pg_database_datlocale as AttrNumber);
        locstr = TextDatumGetCString(datum);
        ReleaseSysCache(tp);
    } else {
        let tp: HeapTuple;
        let datum: Datum;

        tp = SearchSysCache1(COLLOID, ObjectIdGetDatum(collid));
        if !HeapTupleIsValid(tp) {
            elog!(ERROR, "cache lookup failed for collation %u", collid);
        }
        datum = SysCacheGetAttrNotNull(COLLOID, tp, Anum_pg_collation_colllocale as AttrNumber);
        locstr = TextDatumGetCString(datum);
        ReleaseSysCache(tp);
    }

    builtin_validate_locale(GetDatabaseEncoding(), locstr);

    result = MemoryContextAllocZero(context, size_of::<pg_locale_struct>()) as pg_locale_t;

    (*result).__bindgen_anon_1.builtin.locale = MemoryContextStrdup(context, locstr);
    (*result).__bindgen_anon_1.builtin.casemap_full =
        strcmp(locstr, c"PG_UNICODE_FAST".as_ptr()) == 0;
    (*result).deterministic = true;
    (*result).collate_is_c = true;
    (*result).ctype_is_c = strcmp(locstr, c"C".as_ptr()) == 0;
    if !(*result).ctype_is_c {
        (*result).ctype = &raw const ctype_methods_builtin;
    }

    result
}

#[unsafe(no_mangle)]
#[allow(clippy::if_same_then_else)] /* the three tests are kept as the C has them */
pub unsafe extern "C" fn get_collation_actual_version_builtin(
    collcollate: *const c_char,
) -> *mut c_char {
    pg_func!(get_collation_actual_version_builtin);
    /*
     * The supported locales (C, C.UTF-8, and PG_UNICODE_FAST) are all based
     * on memcmp and are not expected to change, but track the version anyway.
     *
     * Note that the character semantics may change for some locales, but the
     * collation version only tracks changes to sort order.
     */
    if strcmp(collcollate, c"C".as_ptr()) == 0 {
        return c"1".as_ptr() as *mut c_char;
    } else if strcmp(collcollate, c"C.UTF-8".as_ptr()) == 0 {
        return c"1".as_ptr() as *mut c_char;
    } else if strcmp(collcollate, c"PG_UNICODE_FAST".as_ptr()) == 0 {
        return c"1".as_ptr() as *mut c_char;
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "invalid locale name \"%s\" for builtin provider",
                collcollate
            )
        );
    }

    /* return NULL;				keep compiler quiet */
}
