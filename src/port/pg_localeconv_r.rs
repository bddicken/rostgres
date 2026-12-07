/*-------------------------------------------------------------------------
 *
 * pg_localeconv_r.rs
 *    Thread-safe implementations of localeconv()
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *    src/port/pg_localeconv_r.rs
 *
 * Ported from pg_localeconv_r.c.  The C file stays in the tree for the
 * frontend programs that compile it (port/DECISIONS.md, 3); the server
 * links this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::offset_of;
#[cfg(not(windows))]
use core::mem::size_of;
#[cfg(not(windows))]
use core::ptr::null_mut;

use pg_sys::libc::errno;
#[cfg(MON_THOUSANDS_SEP)]
use pg_sys::libc::{
    CURRENCY_SYMBOL, DECIMAL_POINT, FRAC_DIGITS, GROUPING, INT_CURR_SYMBOL, INT_FRAC_DIGITS,
    MON_DECIMAL_POINT, MON_GROUPING, MON_THOUSANDS_SEP, N_CS_PRECEDES, N_SEP_BY_SPACE, N_SIGN_POSN,
    NEGATIVE_SIGN, P_CS_PRECEDES, P_SEP_BY_SPACE, P_SIGN_POSN, POSITIVE_SIGN, THOUSANDS_SEP,
};
#[cfg(not(windows))]
use pg_sys::libc::{ENOENT, memset};
use pg_sys::*;

/* #if !defined(WIN32): <langinfo.h>, <pthread.h> */

pg_check_decl!(pg_localeconv_free(_));
pg_check_decl!(pg_localeconv_r(_, _, _));

/*
 * #ifdef MON_THOUSANDS_SEP
 * / *
 *  * One of glibc's extended langinfo items detected.  Assume that the full set
 *  * is present, which means we can use nl_langinfo_l() instead of localeconv().
 *  * /
 * #define TRANSLATE_FROM_LANGINFO
 * #endif
 *
 * TRANSLATE_FROM_LANGINFO is therefore cfg(MON_THOUSANDS_SEP) below.
 */

struct lconv_member_info {
    is_string: bool,
    category: c_int,
    offset: usize,
    /* #ifdef TRANSLATE_FROM_LANGINFO */
    #[cfg(MON_THOUSANDS_SEP)]
    item: nl_item,
    /* #endif */
}

/* Some macros to declare the lconv members compactly. */
/* #ifdef TRANSLATE_FROM_LANGINFO */
#[cfg(MON_THOUSANDS_SEP)]
macro_rules! LCONV_M {
    ($is_string:expr, $category:expr, $name:ident, $item:ident) => {
        lconv_member_info {
            is_string: $is_string,
            category: $category,
            offset: offset_of!(lconv, $name),
            item: $item,
        }
    };
}
/* #else */
#[cfg(not(MON_THOUSANDS_SEP))]
macro_rules! LCONV_M {
    ($is_string:expr, $category:expr, $name:ident, $item:ident) => {
        lconv_member_info {
            is_string: $is_string,
            category: $category,
            offset: offset_of!(lconv, $name),
        }
    };
}
/* #endif */
macro_rules! LCONV_S {
    ($c:expr, $n:ident, $i:ident) => {
        LCONV_M!(true, $c, $n, $i)
    };
}
macro_rules! LCONV_C {
    ($c:expr, $n:ident, $i:ident) => {
        LCONV_M!(false, $c, $n, $i)
    };
}

/*
 * The work of populating lconv objects is driven by this table.  Since we
 * tolerate non-matching encodings in LC_NUMERIC and LC_MONETARY, we have to
 * call the underlying OS routine multiple times, with the correct locales.
 * The first column of this table says which locale category applies to each struct
 * member.  The second column is the name of the struct member.  The third
 * column is the name of the nl_item, if translating from nl_langinfo_l() (it's
 * always the member name, in upper case).
 */
static table: [lconv_member_info; 18] = [
    /* String fields. */
    LCONV_S!(LC_NUMERIC, decimal_point, DECIMAL_POINT),
    LCONV_S!(LC_NUMERIC, thousands_sep, THOUSANDS_SEP),
    LCONV_S!(LC_NUMERIC, grouping, GROUPING),
    LCONV_S!(LC_MONETARY, int_curr_symbol, INT_CURR_SYMBOL),
    LCONV_S!(LC_MONETARY, currency_symbol, CURRENCY_SYMBOL),
    LCONV_S!(LC_MONETARY, mon_decimal_point, MON_DECIMAL_POINT),
    LCONV_S!(LC_MONETARY, mon_thousands_sep, MON_THOUSANDS_SEP),
    LCONV_S!(LC_MONETARY, mon_grouping, MON_GROUPING),
    LCONV_S!(LC_MONETARY, positive_sign, POSITIVE_SIGN),
    LCONV_S!(LC_MONETARY, negative_sign, NEGATIVE_SIGN),
    /* Character fields. */
    LCONV_C!(LC_MONETARY, int_frac_digits, INT_FRAC_DIGITS),
    LCONV_C!(LC_MONETARY, frac_digits, FRAC_DIGITS),
    LCONV_C!(LC_MONETARY, p_cs_precedes, P_CS_PRECEDES),
    LCONV_C!(LC_MONETARY, p_sep_by_space, P_SEP_BY_SPACE),
    LCONV_C!(LC_MONETARY, n_cs_precedes, N_CS_PRECEDES),
    LCONV_C!(LC_MONETARY, n_sep_by_space, N_SEP_BY_SPACE),
    LCONV_C!(LC_MONETARY, p_sign_posn, P_SIGN_POSN),
    LCONV_C!(LC_MONETARY, n_sign_posn, N_SIGN_POSN),
];

/* i is a loop counter below lengthof(table) at every call */
#[inline(always)]
unsafe fn lconv_string_member(lconv: *mut lconv, i: c_int) -> *mut *mut c_char {
    (lconv as *mut c_char).add(table[i as usize].offset) as *mut *mut c_char
}

#[inline(always)]
unsafe fn lconv_char_member(lconv: *mut lconv, i: c_int) -> *mut c_char {
    (lconv as *mut c_char).add(table[i as usize].offset)
}

/*
 * Free the members of a struct lconv populated by pg_localeconv_r().  The
 * struct itself is in storage provided by the caller of pg_localeconv_r().
 */
/* for (int i = 0; i < lengthof(table); ++i): i is converted to size_t */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_localeconv_free(lconv: *mut lconv) {
    let mut i: c_int = 0;
    while (i as usize) < table.len() {
        if table[i as usize].is_string {
            free(*lconv_string_member(lconv, i) as *mut c_void);
        }
        i += 1;
    }
}

/* #ifdef TRANSLATE_FROM_LANGINFO */
/*
 * Fill in struct lconv members using the equivalent nl_langinfo_l() items.
 */
#[cfg(MON_THOUSANDS_SEP)]
unsafe fn pg_localeconv_from_langinfo(
    dst: *mut lconv,
    monetary_locale: locale_t,
    numeric_locale: locale_t,
) -> c_int {
    let mut i: c_int = 0;
    while (i as usize) < table.len() {
        let locale: locale_t;

        locale = if table[i as usize].category == LC_NUMERIC {
            numeric_locale
        } else {
            monetary_locale
        };

        if table[i as usize].is_string {
            let mut string: *mut c_char;

            string = nl_langinfo_l(table[i as usize].item, locale);
            string = strdup(string);
            if string.is_null() {
                pg_localeconv_free(dst);
                *errno() = ENOMEM as c_int;
                return -1;
            }
            *lconv_string_member(dst, i) = string;
        } else {
            *lconv_char_member(dst, i) = *nl_langinfo_l(table[i as usize].item, locale);
        }
        i += 1;
    }

    0
}
/* #else							/ * not TRANSLATE_FROM_LANGINFO * / */
/*
 * Copy members from a given category.  Note that you have to call this twice
 * to copy the LC_MONETARY and then LC_NUMERIC members.
 */
#[cfg(not(MON_THOUSANDS_SEP))]
unsafe fn pg_localeconv_copy_members(dst: *mut lconv, src: *mut lconv, category: c_int) -> c_int {
    let mut i: c_int = 0;
    while (i as usize) < table.len() {
        if table[i as usize].category != category {
            i += 1;
            continue;
        }

        if table[i as usize].is_string {
            let mut string: *mut c_char;

            string = *lconv_string_member(src, i);
            string = strdup(string);
            if string.is_null() {
                pg_localeconv_free(dst);
                *errno() = ENOMEM as c_int;
                return -1;
            }
            *lconv_string_member(dst, i) = string;
        } else {
            *lconv_char_member(dst, i) = *lconv_char_member(src, i);
        }
        i += 1;
    }

    0
}
/* #endif							/ * not TRANSLATE_FROM_LANGINFO * / */

/*
 * A thread-safe routine to get a copy of the lconv struct for a given
 * LC_NUMERIC and LC_MONETARY.  Different approaches are used on different
 * OSes, because the standard interface is so multi-threading unfriendly.
 *
 * 1.  On Windows, there is no uselocale(), but there is a way to put
 * setlocale() into a thread-local mode temporarily.  Its localeconv() is
 * documented as returning a pointer to thread-local storage, so we don't have
 * to worry about concurrent callers.
 *
 * 2.  On Glibc, as an extension, all the information required to populate
 * struct lconv is also available via nl_langpath_l(), which is thread-safe.
 *
 * 3.  On macOS and *BSD, there is localeconv_l(), so we can create a temporary
 * locale_t to pass in, and the result is a pointer to storage associated with
 * the locale_t so we control its lifetime and we don't have to worry about
 * concurrent calls clobbering it.
 *
 * 4.  Otherwise, we wrap plain old localeconv() in uselocale() to avoid
 * touching the global locale, but the output buffer is allowed by the standard
 * to be overwritten by concurrent calls to localeconv().  We protect against
 * _this_ function doing that with a Big Lock, but there isn't much we can do
 * about code outside our tree that might call localeconv(), given such a poor
 * interface.
 *
 * The POSIX standard explicitly says that it is undefined what happens if
 * LC_MONETARY or LC_NUMERIC imply an encoding (codeset) different from that
 * implied by LC_CTYPE.  In practice, all Unix-ish platforms seem to believe
 * that localeconv() should return strings that are encoded in the codeset
 * implied by the LC_MONETARY or LC_NUMERIC locale name.  On Windows, LC_CTYPE
 * has to match to get sane results.
 *
 * To get predictable results on all platforms, we'll call the underlying
 * routines with LC_ALL set to the appropriate locale for each set of members,
 * and merge the results.  Three members of the resulting object are therefore
 * guaranteed to be encoded with LC_NUMERIC's codeset: "decimal_point",
 * "thousands_sep" and "grouping".  All other members are encoded with
 * LC_MONETARY's codeset.
 *
 * Returns 0 on success.  Returns non-zero on failure, and sets errno.  On
 * success, the caller is responsible for calling pg_localeconv_free() on the
 * output struct to free the string members it contains.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_localeconv_r(
    lc_monetary: *const c_char,
    lc_numeric: *const c_char,
    output: *mut lconv,
) -> c_int {
    /* #ifdef WIN32 */
    #[cfg(windows)]
    {
        let mut save_lc_ctype: *mut wchar_t = core::ptr::null_mut();
        let mut save_lc_monetary: *mut wchar_t = core::ptr::null_mut();
        let mut save_lc_numeric: *mut wchar_t = core::ptr::null_mut();
        let save_config_thread_locale: c_int;
        let mut result: c_int = -1;

        /* Put setlocale() into thread-local mode. */
        save_config_thread_locale = _configthreadlocale(_ENABLE_PER_THREAD_LOCALE);

        'exit: {
            /*
             * Capture the current values as wide strings.  Otherwise, we might not be
             * able to restore them if their names contain non-ASCII characters and
             * the intermediate locale changes the expected encoding.  We don't want
             * to leave the caller in an unexpected state by failing to restore, or
             * crash the runtime library.
             */
            save_lc_ctype = _wsetlocale(LC_CTYPE, core::ptr::null());
            if save_lc_ctype.is_null() || {
                save_lc_ctype = wcsdup(save_lc_ctype);
                save_lc_ctype.is_null()
            } {
                break 'exit;
            }
            save_lc_monetary = _wsetlocale(LC_MONETARY, core::ptr::null());
            if save_lc_monetary.is_null() || {
                save_lc_monetary = wcsdup(save_lc_monetary);
                save_lc_monetary.is_null()
            } {
                break 'exit;
            }
            save_lc_numeric = _wsetlocale(LC_NUMERIC, core::ptr::null());
            if save_lc_numeric.is_null() || {
                save_lc_numeric = wcsdup(save_lc_numeric);
                save_lc_numeric.is_null()
            } {
                break 'exit;
            }

            memset(output as *mut c_void, 0, core::mem::size_of::<lconv>());

            /* Copy the LC_MONETARY members. */
            if setlocale(LC_ALL, lc_monetary).is_null() {
                break 'exit;
            }
            result = pg_localeconv_copy_members(output, localeconv(), LC_MONETARY);
            if result != 0 {
                break 'exit;
            }

            /* Copy the LC_NUMERIC members. */
            if setlocale(LC_ALL, lc_numeric).is_null() {
                break 'exit;
            }
            result = pg_localeconv_copy_members(output, localeconv(), LC_NUMERIC);
        }

        /* exit: */
        /* Restore everything we changed. */
        if !save_lc_ctype.is_null() {
            _wsetlocale(LC_CTYPE, save_lc_ctype);
            free(save_lc_ctype as *mut c_void);
        }
        if !save_lc_monetary.is_null() {
            _wsetlocale(LC_MONETARY, save_lc_monetary);
            free(save_lc_monetary as *mut c_void);
        }
        if !save_lc_numeric.is_null() {
            _wsetlocale(LC_NUMERIC, save_lc_numeric);
            free(save_lc_numeric as *mut c_void);
        }
        _configthreadlocale(save_config_thread_locale);

        result
    }
    /* #else							/ * !WIN32 * / */
    #[cfg(not(windows))]
    {
        let monetary_locale: locale_t;
        let numeric_locale: locale_t;
        #[cfg_attr(MON_THOUSANDS_SEP, allow(unused_mut))]
        let mut result: c_int;

        /*
         * All variations on Unix require locale_t objects for LC_MONETARY and
         * LC_NUMERIC.  We'll set all locale categories, so that we can don't have
         * to worry about POSIX's undefined behavior if LC_CTYPE's encoding
         * doesn't match.
         */
        *errno() = ENOENT;
        monetary_locale = newlocale(LC_ALL_MASK, lc_monetary, null_mut());
        if monetary_locale.is_null() {
            return -1;
        }
        numeric_locale = newlocale(LC_ALL_MASK, lc_numeric, null_mut());
        if numeric_locale.is_null() {
            freelocale(monetary_locale);
            return -1;
        }

        memset(output as *mut c_void, 0, size_of::<lconv>());
        /* #if defined(TRANSLATE_FROM_LANGINFO) */
        #[cfg(MON_THOUSANDS_SEP)]
        {
            /* Copy from non-standard nl_langinfo_l() extended items. */
            result = pg_localeconv_from_langinfo(output, monetary_locale, numeric_locale);
        }
        /* #elif defined(HAVE_LOCALECONV_L) */
        #[cfg(all(not(MON_THOUSANDS_SEP), HAVE_LOCALECONV_L))]
        {
            /* Copy the LC_MONETARY members from a thread-safe lconv object. */
            result = pg_localeconv_copy_members(output, localeconv_l(monetary_locale), LC_MONETARY);
            if result == 0 {
                /* Copy the LC_NUMERIC members from a thread-safe lconv object. */
                result =
                    pg_localeconv_copy_members(output, localeconv_l(numeric_locale), LC_NUMERIC);
            }
        }
        /* #else */
        #[cfg(all(not(MON_THOUSANDS_SEP), not(HAVE_LOCALECONV_L)))]
        {
            /* We have nothing better than standard POSIX facilities. */
            {
                static mut big_lock: pthread_mutex_t = PTHREAD_MUTEX_INITIALIZER;
                let save_locale: locale_t;

                pthread_mutex_lock(&raw mut big_lock);
                /* Copy the LC_MONETARY members. */
                save_locale = uselocale(monetary_locale);
                result = pg_localeconv_copy_members(output, localeconv(), LC_MONETARY);
                if result == 0 {
                    /* Copy the LC_NUMERIC members. */
                    uselocale(numeric_locale);
                    result = pg_localeconv_copy_members(output, localeconv(), LC_NUMERIC);
                }
                pthread_mutex_unlock(&raw mut big_lock);

                uselocale(save_locale);
            }
        }
        /* #endif */

        freelocale(monetary_locale);
        freelocale(numeric_locale);

        result
    }
    /* #endif							/ * !WIN32 * / */
}
