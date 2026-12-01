/*-----------------------------------------------------------------------
 *
 * PostgreSQL locale utilities
 *
 * Portions Copyright (c) 2002-2026, PostgreSQL Global Development Group
 *
 * src/backend/utils/adt/pg_locale.rs
 *
 * Ported from pg_locale.c.
 *
 *-----------------------------------------------------------------------
 */

/*----------
 * Here is how the locale stuff is handled: LC_COLLATE and LC_CTYPE
 * are fixed at CREATE DATABASE time, stored in pg_database, and cannot
 * be changed. Thus, the effects of strcoll(), strxfrm(), isupper(),
 * toupper(), etc. are always in the same fixed locale.
 *
 * LC_MESSAGES is settable at run time and will take effect
 * immediately.
 *
 * The other categories, LC_MONETARY, LC_NUMERIC, and LC_TIME are
 * permanently set to "C", and then we use temporary locale_t
 * objects when we need to look up locale data based on the GUCs
 * of the same name.  Information is cached when the GUCs change.
 * The cached information is only used by the formatting functions
 * (to_char, etc.) and the money type.  For the user, this should all be
 * transparent.
 *----------
 */

use core::ffi::{CStr, c_char, c_int, c_uchar, c_void};
use core::mem::{MaybeUninit, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{ENOENT, errno, memcmp, memcpy, strcmp, strlen};
use pg_sys::*;

use crate::pg_locale_builtin::{create_pg_locale_builtin, get_collation_actual_version_builtin};
use crate::pg_locale_icu::create_pg_locale_icu;
#[cfg(USE_ICU)]
use crate::pg_locale_icu::{get_collation_actual_version_icu, pg_ucol_open};
use crate::pg_locale_libc::{create_pg_locale_libc, get_collation_actual_version_libc};

pg_check_decl!(pg_perm_setlocale(_, _));
pg_check_decl!(check_locale(_, _, _));
pg_check_decl!(check_locale_monetary(_, _, _));
pg_check_decl!(assign_locale_monetary(_, _));
pg_check_decl!(check_locale_numeric(_, _, _));
pg_check_decl!(assign_locale_numeric(_, _));
pg_check_decl!(check_locale_time(_, _, _));
pg_check_decl!(assign_locale_time(_, _));
pg_check_decl!(check_locale_messages(_, _, _));
pg_check_decl!(assign_locale_messages(_, _));
pg_check_decl!(PGLC_localeconv());
pg_check_decl!(cache_locale_time());
pg_check_decl!(init_database_collation());
pg_check_decl!(pg_database_locale());
pg_check_decl!(pg_newlocale_from_collation(_));
pg_check_decl!(get_collation_actual_version(_, _));
pg_check_decl!(pg_strlower(_, _, _, _, _));
pg_check_decl!(pg_strtitle(_, _, _, _, _));
pg_check_decl!(pg_strupper(_, _, _, _, _));
pg_check_decl!(pg_strfold(_, _, _, _, _));
pg_check_decl!(pg_strcoll(_, _, _));
pg_check_decl!(pg_strncoll(_, _, _, _, _));
pg_check_decl!(pg_strxfrm_enabled(_));
pg_check_decl!(pg_strxfrm(_, _, _, _));
pg_check_decl!(pg_strnxfrm(_, _, _, _, _));
pg_check_decl!(pg_strxfrm_prefix_enabled(_));
pg_check_decl!(pg_strxfrm_prefix(_, _, _, _));
pg_check_decl!(pg_strnxfrm_prefix(_, _, _, _, _));
pg_check_decl!(pg_iswdigit(_, _));
pg_check_decl!(pg_iswalpha(_, _));
pg_check_decl!(pg_iswalnum(_, _));
pg_check_decl!(pg_iswupper(_, _));
pg_check_decl!(pg_iswlower(_, _));
pg_check_decl!(pg_iswgraph(_, _));
pg_check_decl!(pg_iswprint(_, _));
pg_check_decl!(pg_iswpunct(_, _));
pg_check_decl!(pg_iswspace(_, _));
pg_check_decl!(pg_iswxdigit(_, _));
pg_check_decl!(pg_iswcased(_, _));
pg_check_decl!(pg_towupper(_, _));
pg_check_decl!(pg_towlower(_, _));
pg_check_decl!(pg_icu_unicode_version());
pg_check_decl!(builtin_locale_encoding(_));
pg_check_decl!(builtin_validate_locale(_, _));
pg_check_decl!(icu_language_tag(_, _));
pg_check_decl!(icu_validate_locale(_));

/*
 * The C includes <time.h>, and <unicode/ucol.h> under #ifdef USE_ICU and
 * <shlwapi.h> under #ifdef WIN32.  The C library's declarations come from
 * pg_sys (SYSTEM_ALLOWLIST in build.rs, and pg_sys::libc), the ICU ones
 * from pg_sys too (ICU_FUNCTIONS).
 *
 * #ifdef WIN32 is #[cfg(windows)].  #ifdef LC_MESSAGES is
 * #[cfg(any(not(windows), ENABLE_NLS))]: every C library Postgres supports
 * outside Windows defines LC_MESSAGES in <locale.h>; the Windows C library
 * does not, and there it is defined only by GNU libintl's <libintl.h>,
 * which c.h includes under ENABLE_NLS.
 *
 * pg_sys has no declarations of the Windows API (MultiByteToWideChar(),
 * _create_locale(), GetLocaleInfoEx() and the rest) yet, so a Windows build
 * fails to compile in the #[cfg(windows)] code below until they are added,
 * as in pg_locale_libc.rs.
 */

/* Error triggered for locale-sensitive subroutines */
/*
 * #define PGLOCALE_SUPPORT_ERROR(provider) \
 *	elog(ERROR, "unsupported collprovider for %s: %c", __func__, provider)
 *
 * A macro, as in C, because it reports the function it is written in: the
 * __PG_FUNC__ of the enclosing pg_func!.  The char is promoted to int for
 * %c.
 */
macro_rules! PGLOCALE_SUPPORT_ERROR {
    ($provider:expr) => {
        elog!(
            ERROR,
            "unsupported collprovider for %s: %c",
            __PG_FUNC__,
            ($provider) as c_int
        )
    };
}

/*
 * This should be large enough that most strings will fit, but small enough
 * that we feel comfortable putting it on the stack
 */
/* #define TEXTBUFLEN 1024: not used in this file */

const MAX_L10N_DATA: usize = 80;

/*
 * pg_locale_builtin.c:
 * extern pg_locale_t create_pg_locale_builtin(Oid collid, MemoryContext context);
 * extern char *get_collation_actual_version_builtin(const char *collcollate);
 *
 * pg_locale_icu.c:
 * #ifdef USE_ICU
 * extern UCollator *pg_ucol_open(const char *loc_str);
 * extern char *get_collation_actual_version_icu(const char *collcollate);
 * #endif
 * extern pg_locale_t create_pg_locale_icu(Oid collid, MemoryContext context);
 *
 * pg_locale_libc.c:
 * extern pg_locale_t create_pg_locale_libc(Oid collid, MemoryContext context);
 * extern char *get_collation_actual_version_libc(const char *collcollate);
 *
 * No header declares these.  Their ports are in this crate, so they are
 * imported from their modules above (the same functions, with the same C
 * signatures, that C callers reach by these names).
 */

/* GUC settings */
#[unsafe(no_mangle)]
pub static mut locale_messages: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut locale_monetary: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut locale_numeric: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut locale_time: *mut c_char = null_mut();

#[unsafe(no_mangle)]
pub static mut icu_validation_level: c_int = WARNING;

/*
 * lc_time localization cache.
 *
 * We use only the first 7 or 12 entries of these arrays.  The last array
 * element is left as NULL for the convenience of outside code that wants
 * to sequentially scan these arrays.
 */
#[unsafe(no_mangle)]
pub static mut localized_abbrev_days: [*mut c_char; 7 + 1] = [null_mut(); 7 + 1];
#[unsafe(no_mangle)]
pub static mut localized_full_days: [*mut c_char; 7 + 1] = [null_mut(); 7 + 1];
#[unsafe(no_mangle)]
pub static mut localized_abbrev_months: [*mut c_char; 12 + 1] = [null_mut(); 12 + 1];
#[unsafe(no_mangle)]
pub static mut localized_full_months: [*mut c_char; 12 + 1] = [null_mut(); 12 + 1];

/* the GUC variables have the types utils/pg_locale.h declares for them */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut *mut c_char; 2] = [&raw mut pg_sys::locale_messages, &raw mut locale_messages];
        let _: [*mut *mut c_char; 2] = [&raw mut pg_sys::locale_monetary, &raw mut locale_monetary];
        let _: [*mut *mut c_char; 2] = [&raw mut pg_sys::locale_numeric, &raw mut locale_numeric];
        let _: [*mut *mut c_char; 2] = [&raw mut pg_sys::locale_time, &raw mut locale_time];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::icu_validation_level,
            &raw mut icu_validation_level,
        ];
        /* the header declares the arrays without a size: compare elements */
        let _: [*mut *mut c_char; 4] = [
            (&raw mut pg_sys::localized_abbrev_days).cast::<*mut c_char>(),
            (&raw mut pg_sys::localized_full_days).cast::<*mut c_char>(),
            (&raw mut pg_sys::localized_abbrev_months).cast::<*mut c_char>(),
            (&raw mut pg_sys::localized_full_months).cast::<*mut c_char>(),
        ];
        let _: [*mut c_char; 4] = [
            unsafe { localized_abbrev_days[0] },
            unsafe { localized_full_days[0] },
            unsafe { localized_abbrev_months[0] },
            unsafe { localized_full_months[0] },
        ];
    }
};

static mut default_locale: pg_locale_t = null_mut();

/* indicates whether locale information cache is valid */
static mut CurrentLocaleConvValid: bool = false;
static mut CurrentLCTimeValid: bool = false;

static mut c_locale: pg_locale_struct = pg_locale_struct {
    deterministic: true,
    collate_is_c: true,
    ctype_is_c: true,
    /* the members the C's designated initializer leaves out are zero */
    is_default: false,
    collate: core::ptr::null(),
    ctype: core::ptr::null(),
    __bindgen_anon_1: unsafe { zeroed() },
};

/* Cache for collation-related knowledge */

#[repr(C)]
struct collation_cache_entry {
    collid: Oid,         /* hash key: pg_collation OID */
    locale: pg_locale_t, /* locale_t struct, or 0 if not valid */

    /* needed for simplehash */
    hash: uint32,
    status: c_char,
}

/*
 * #define SH_PREFIX		collation_cache
 * #define SH_ELEMENT_TYPE	collation_cache_entry
 * #define SH_KEY_TYPE		Oid
 * #define SH_KEY			collid
 * #define SH_HASH_KEY(tb, key)   	murmurhash32((uint32) key)
 * #define SH_EQUAL(tb, a, b)		(a == b)
 * #define SH_GET_HASH(tb, a)		a->hash
 * #define SH_SCOPE		static inline
 * #define SH_STORE_HASH
 * #define SH_DECLARE
 * #define SH_DEFINE
 * #include "lib/simplehash.h"
 *
 * The template's Rust form is in pg_sys (include/lib/simplehash.rs).
 */
struct collation_cache;

impl SimpleHash for collation_cache {
    type SH_ELEMENT_TYPE = collation_cache_entry;
    type SH_KEY_TYPE = Oid;

    const SH_STORE_HASH: bool = true;

    const SH_COMPUTE_SIZE_NAME: &'static CStr = c"collation_cache_compute_size";
    const SH_INSERT_HASH_INTERNAL_NAME: &'static CStr = c"collation_cache_insert_hash_internal";

    unsafe fn SH_KEY(a: *mut collation_cache_entry) -> *mut Oid {
        &raw mut (*a).collid
    }

    unsafe fn SH_STATUS_MEMBER(a: *mut collation_cache_entry) -> *mut c_char {
        &raw mut (*a).status
    }

    unsafe fn SH_HASH_KEY(_tb: *mut collation_cache_hash, key: Oid) -> uint32 {
        murmurhash32(key as uint32)
    }

    unsafe fn SH_EQUAL(_tb: *mut collation_cache_hash, a: Oid, b: Oid) -> bool {
        a == b
    }

    unsafe fn SH_GET_HASH(
        _tb: *mut collation_cache_hash,
        a: *mut collation_cache_entry,
    ) -> *mut uint32 {
        &raw mut (*a).hash
    }
}

type collation_cache_hash = SH_TYPE<collation_cache>;

/* the functions of the template that this file calls, by their C names */
unsafe fn collation_cache_create(
    ctx: MemoryContext,
    nelements: uint32,
    private_data: *mut c_void,
) -> *mut collation_cache_hash {
    SH_CREATE(ctx, nelements, private_data)
}

unsafe fn collation_cache_insert(
    tb: *mut collation_cache_hash,
    key: Oid,
    found: *mut bool,
) -> *mut collation_cache_entry {
    SH_INSERT(tb, key, found)
}

static mut CollationCacheContext: MemoryContext = null_mut();
static mut CollationCache: *mut collation_cache_hash = null_mut();

/*
 * The collation cache is often accessed repeatedly for the same collation, so
 * remember the last one used.
 */
static mut last_collation_cache_oid: Oid = InvalidOid;
static mut last_collation_cache_locale: pg_locale_t = null_mut();

/*
 * #if defined(WIN32) && defined(LC_MESSAGES)
 * static char *IsoLocaleName(const char *);
 * #endif
 *
 * (A forward declaration; Rust needs none.)
 */

/*
 * pg_perm_setlocale
 *
 * This wraps the libc function setlocale(), with two additions.  First, when
 * changing LC_CTYPE, update gettext's encoding for the current message
 * domain.  GNU gettext automatically tracks LC_CTYPE on most platforms, but
 * not on Windows.  Second, if the operation is successful, the corresponding
 * LC_XXX environment variable is set to match.  By setting the environment
 * variable, we ensure that any subsequent use of setlocale(..., "") will
 * preserve the settings made through this routine.  Of course, LC_ALL must
 * also be unset to fully ensure that, but that has to be done elsewhere after
 * all the individual LC_XXX variables have been set correctly.  (Thank you
 * Perl for making this kluge necessary.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_perm_setlocale(category: c_int, locale: *const c_char) -> *mut c_char {
    pg_func!(pg_perm_setlocale);
    let mut result: *mut c_char;
    let envvar: *const c_char;

    /* #ifndef WIN32 */
    #[cfg(not(windows))]
    {
        result = setlocale(category, locale);
    }
    /* #else */
    #[cfg(windows)]
    {
        /*
         * On Windows, setlocale(LC_MESSAGES) does not work, so just assume that
         * the given value is good and set it in the environment variables. We
         * must ignore attempts to set to "", which means "keep using the old
         * environment value".
         */
        /* #ifdef LC_MESSAGES */
        #[cfg(ENABLE_NLS)]
        if category == LC_MESSAGES {
            result = locale as *mut c_char;
            if locale.is_null() || *locale == b'\0' as c_char {
                return result;
            }
        } else {
            result = setlocale(category, locale);
        }
        /* #else: the else branch alone */
        #[cfg(not(ENABLE_NLS))]
        {
            result = setlocale(category, locale);
        }
        /* #endif */
    }
    /* #endif (WIN32) */

    if result.is_null() {
        return result; /* fall out immediately on failure */
    }

    /*
     * Use the right encoding in translated messages.  Under ENABLE_NLS, let
     * pg_bind_textdomain_codeset() figure it out.  Under !ENABLE_NLS, message
     * format strings are ASCII, but database-encoding strings may enter the
     * message via %s.  This makes the overall message encoding equal to the
     * database encoding.
     */
    if category == LC_CTYPE {
        static mut save_lc_ctype: [c_char; LOCALE_NAME_BUFLEN as usize] =
            [0; LOCALE_NAME_BUFLEN as usize];

        /* copy setlocale() return value before callee invokes it again */
        strlcpy(
            (&raw mut save_lc_ctype).cast::<c_char>(),
            result,
            size_of::<[c_char; LOCALE_NAME_BUFLEN as usize]>() as _,
        );
        result = (&raw mut save_lc_ctype).cast::<c_char>();

        /* #ifdef ENABLE_NLS */
        #[cfg(ENABLE_NLS)]
        SetMessageEncoding(pg_bind_textdomain_codeset(textdomain(core::ptr::null())));
        /* #else */
        #[cfg(not(ENABLE_NLS))]
        SetMessageEncoding(GetDatabaseEncoding());
        /* #endif */
    }

    match category {
        LC_COLLATE => {
            envvar = c"LC_COLLATE".as_ptr();
        }
        LC_CTYPE => {
            envvar = c"LC_CTYPE".as_ptr();
        }
        /* #ifdef LC_MESSAGES */
        #[cfg(any(not(windows), ENABLE_NLS))]
        LC_MESSAGES => {
            envvar = c"LC_MESSAGES".as_ptr();
            /* #ifdef WIN32 */
            #[cfg(windows)]
            {
                result = IsoLocaleName(locale);
                if result.is_null() {
                    result = locale as *mut c_char;
                }
                elog!(DEBUG3, "IsoLocaleName() executed; locale: \"%s\"", result);
            }
            /* #endif */ /* WIN32 */
        }
        /* #endif */ /* LC_MESSAGES */
        LC_MONETARY => {
            envvar = c"LC_MONETARY".as_ptr();
        }
        LC_NUMERIC => {
            envvar = c"LC_NUMERIC".as_ptr();
        }
        LC_TIME => {
            envvar = c"LC_TIME".as_ptr();
        }
        _ => {
            elog!(FATAL, "unrecognized LC category: %d", category);
            /* return NULL; keep compiler quiet: unreachable here */
        }
    }

    if setenv(envvar, result, 1) != 0 {
        return null_mut();
    }

    result
}

/*
 * Is the locale name valid for the locale category?
 *
 * If successful, and canonname isn't NULL, a palloc'd copy of the locale's
 * canonical name is stored there.  This is especially useful for figuring out
 * what locale name "" means (ie, the server environment value).  (Actually,
 * it seems that on most implementations that's the only thing it's good for;
 * we could wish that setlocale gave back a canonically spelled version of
 * the locale name, but typically it doesn't.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_locale(
    category: c_int,
    locale: *const c_char,
    canonname: *mut *mut c_char,
) -> bool {
    pg_func!(check_locale);
    let mut save: *mut c_char;
    let res: *mut c_char;

    /* Don't let Windows' non-ASCII locale names in. */
    if !pg_is_ascii(locale) {
        ereport!(
            WARNING,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("locale name \"%s\" contains non-ASCII characters", locale)
        );
        return false;
    }

    if !canonname.is_null() {
        *canonname = null_mut(); /* in case of failure */
    }

    save = setlocale(category, core::ptr::null());
    if save.is_null() {
        return false; /* won't happen, we hope */
    }

    /* save may be pointing at a modifiable scratch variable, see above. */
    save = pstrdup(save);

    /* set the locale with setlocale, to see if it accepts it. */
    res = setlocale(category, locale);

    /* save canonical name if requested. */
    if !res.is_null() && !canonname.is_null() {
        *canonname = pstrdup(res);
    }

    /* restore old value. */
    if setlocale(category, save).is_null() {
        elog!(WARNING, "failed to restore old locale \"%s\"", save);
    }
    pfree(save.cast::<c_void>());

    /* Don't let Windows' non-ASCII locale names out. */
    if !canonname.is_null() && !(*canonname).is_null() && !pg_is_ascii(*canonname) {
        ereport!(
            WARNING,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "locale name \"%s\" contains non-ASCII characters",
                *canonname
            )
        );
        pfree((*canonname).cast::<c_void>());
        *canonname = null_mut();
        return false;
    }

    !res.is_null()
}

/*
 * GUC check/assign hooks
 *
 * For most locale categories, the assign hook doesn't actually set the locale
 * permanently, just reset flags so that the next use will cache the
 * appropriate values.  (See explanation at the top of this file.)
 *
 * Note: we accept value = "" as selecting the postmaster's environment
 * value, whatever it was (so long as the environment setting is legal).
 * This will have been locked down by an earlier call to pg_perm_setlocale.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_locale_monetary(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    check_locale(LC_MONETARY, *newval, null_mut())
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_locale_monetary(newval: *const c_char, extra: *mut c_void) {
    CurrentLocaleConvValid = false;
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_locale_numeric(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    check_locale(LC_NUMERIC, *newval, null_mut())
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_locale_numeric(newval: *const c_char, extra: *mut c_void) {
    CurrentLocaleConvValid = false;
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_locale_time(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    check_locale(LC_TIME, *newval, null_mut())
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_locale_time(newval: *const c_char, extra: *mut c_void) {
    CurrentLCTimeValid = false;
}

/*
 * We allow LC_MESSAGES to actually be set globally.
 *
 * Note: we normally disallow value = "" because it wouldn't have consistent
 * semantics (it'd effectively just use the previous value).  However, this
 * is the value passed for PGC_S_DEFAULT, so don't complain in that case,
 * not even if the attempted setting fails due to invalid environment value.
 * The idea there is just to accept the environment setting *if possible*
 * during startup, until we can read the proper value from postgresql.conf.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables, clippy::needless_bool)] /* the if is the C's */
pub unsafe extern "C" fn check_locale_messages(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    if **newval == b'\0' as c_char {
        if source == PGC_S_DEFAULT {
            return true;
        } else {
            return false;
        }
    }

    /*
     * LC_MESSAGES category does not exist everywhere, but accept it anyway
     *
     * On Windows, we can't even check the value, so accept blindly
     */
    /* #if defined(LC_MESSAGES) && !defined(WIN32) */
    #[cfg(not(windows))]
    return check_locale(LC_MESSAGES, *newval, null_mut());
    /* #else */
    #[cfg(windows)]
    return true;
    /* #endif */
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_locale_messages(newval: *const c_char, extra: *mut c_void) {
    /*
     * LC_MESSAGES category does not exist everywhere, but accept it anyway.
     * We ignore failure, as per comment above.
     */
    /* #ifdef LC_MESSAGES */
    #[cfg(any(not(windows), ENABLE_NLS))]
    {
        let _ = pg_perm_setlocale(LC_MESSAGES, newval);
    }
    /* #endif */
}

/*
 * Frees the malloced content of a struct lconv.  (But not the struct
 * itself.)  It's important that this not throw elog(ERROR).
 */
unsafe fn free_struct_lconv(s: *mut lconv) {
    free((*s).decimal_point.cast::<c_void>());
    free((*s).thousands_sep.cast::<c_void>());
    free((*s).grouping.cast::<c_void>());
    free((*s).int_curr_symbol.cast::<c_void>());
    free((*s).currency_symbol.cast::<c_void>());
    free((*s).mon_decimal_point.cast::<c_void>());
    free((*s).mon_thousands_sep.cast::<c_void>());
    free((*s).mon_grouping.cast::<c_void>());
    free((*s).positive_sign.cast::<c_void>());
    free((*s).negative_sign.cast::<c_void>());
}

/*
 * Check that all fields of a struct lconv (or at least, the ones we care
 * about) are non-NULL.  The field list must match free_struct_lconv().
 */
unsafe fn struct_lconv_is_valid(s: *mut lconv) -> bool {
    if (*s).decimal_point.is_null() {
        return false;
    }
    if (*s).thousands_sep.is_null() {
        return false;
    }
    if (*s).grouping.is_null() {
        return false;
    }
    if (*s).int_curr_symbol.is_null() {
        return false;
    }
    if (*s).currency_symbol.is_null() {
        return false;
    }
    if (*s).mon_decimal_point.is_null() {
        return false;
    }
    if (*s).mon_thousands_sep.is_null() {
        return false;
    }
    if (*s).mon_grouping.is_null() {
        return false;
    }
    if (*s).positive_sign.is_null() {
        return false;
    }
    if (*s).negative_sign.is_null() {
        return false;
    }
    true
}

/*
 * Convert the strdup'd string at *str from the specified encoding to the
 * database encoding.
 *
 * str is a raw pointer, as the C's char **: PGLC_localeconv() calls this
 * inside a PG_TRY body on fields of a local its handler reads, and no &mut
 * to such a local may reach a Rust function there (port/RULES.md,
 * section 7).
 */
unsafe fn db_encoding_convert(encoding: c_int, str: *mut *mut c_char) {
    pg_func!(db_encoding_convert);
    let pstr: *mut c_char;
    let mstr: *mut c_char;

    /* convert the string to the database encoding */
    pstr = pg_any_to_server(*str, strlen(*str) as c_int, encoding);
    if pstr == *str {
        return; /* no conversion happened */
    }

    /* need it malloc'd not palloc'd */
    mstr = strdup(pstr);
    if mstr.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory")
        );
    }

    /* replace old string */
    free((*str).cast::<c_void>());
    *str = mstr;

    pfree(pstr.cast::<c_void>());
}

/*
 * Return the POSIX lconv struct (contains number/money formatting
 * information) with locale information for all categories.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PGLC_localeconv() -> *mut lconv {
    pg_func!(PGLC_localeconv);
    static mut CurrentLocaleConv: lconv = unsafe { zeroed() };
    static mut CurrentLocaleConvAllocated: bool = false;
    let extlconv: *mut lconv;
    let mut tmp: MaybeUninit<lconv> = MaybeUninit::uninit();
    let mut worklconv: lconv = zeroed();

    /* Did we do it already? */
    if CurrentLocaleConvValid {
        return &raw mut CurrentLocaleConv;
    }

    /* Free any already-allocated storage */
    if CurrentLocaleConvAllocated {
        free_struct_lconv(&raw mut CurrentLocaleConv);
        CurrentLocaleConvAllocated = false;
    }

    /*
     * Use thread-safe method of obtaining a copy of lconv from the operating
     * system.
     */
    if pg_localeconv_r(locale_monetary, locale_numeric, tmp.as_mut_ptr()) != 0 {
        elog!(
            ERROR,
            "could not get lconv for LC_MONETARY = \"%s\", LC_NUMERIC = \"%s\": %m",
            locale_monetary,
            locale_numeric
        );
    }

    /* Must copy data now so we can re-encode it. */
    extlconv = tmp.as_mut_ptr();
    worklconv.decimal_point = strdup((*extlconv).decimal_point);
    worklconv.thousands_sep = strdup((*extlconv).thousands_sep);
    worklconv.grouping = strdup((*extlconv).grouping);
    worklconv.int_curr_symbol = strdup((*extlconv).int_curr_symbol);
    worklconv.currency_symbol = strdup((*extlconv).currency_symbol);
    worklconv.mon_decimal_point = strdup((*extlconv).mon_decimal_point);
    worklconv.mon_thousands_sep = strdup((*extlconv).mon_thousands_sep);
    worklconv.mon_grouping = strdup((*extlconv).mon_grouping);
    worklconv.positive_sign = strdup((*extlconv).positive_sign);
    worklconv.negative_sign = strdup((*extlconv).negative_sign);
    /* Copy scalar fields as well */
    worklconv.int_frac_digits = (*extlconv).int_frac_digits;
    worklconv.frac_digits = (*extlconv).frac_digits;
    worklconv.p_cs_precedes = (*extlconv).p_cs_precedes;
    worklconv.p_sep_by_space = (*extlconv).p_sep_by_space;
    worklconv.n_cs_precedes = (*extlconv).n_cs_precedes;
    worklconv.n_sep_by_space = (*extlconv).n_sep_by_space;
    worklconv.p_sign_posn = (*extlconv).p_sign_posn;
    worklconv.n_sign_posn = (*extlconv).n_sign_posn;

    /* Free the contents of the object populated by pg_localeconv_r(). */
    pg_localeconv_free(tmp.as_mut_ptr());

    /* If any of the preceding strdup calls failed, complain now. */
    if !struct_lconv_is_valid(&raw mut worklconv) {
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory")
        );
    }

    let mut pg_try = PG_TRY(|| {
        let mut encoding: c_int;

        /*
         * Now we must perform encoding conversion from whatever's associated
         * with the locales into the database encoding.  If we can't identify
         * the encoding implied by LC_NUMERIC or LC_MONETARY (ie we get -1),
         * use PG_SQL_ASCII, which will result in just validating that the
         * strings are OK in the database encoding.
         */
        encoding = pg_get_encoding_from_locale(locale_numeric, true);
        if encoding < 0 {
            encoding = PG_SQL_ASCII as c_int;
        }

        db_encoding_convert(encoding, &raw mut worklconv.decimal_point);
        db_encoding_convert(encoding, &raw mut worklconv.thousands_sep);
        /* grouping is not text and does not require conversion */

        encoding = pg_get_encoding_from_locale(locale_monetary, true);
        if encoding < 0 {
            encoding = PG_SQL_ASCII as c_int;
        }

        db_encoding_convert(encoding, &raw mut worklconv.int_curr_symbol);
        db_encoding_convert(encoding, &raw mut worklconv.currency_symbol);
        db_encoding_convert(encoding, &raw mut worklconv.mon_decimal_point);
        db_encoding_convert(encoding, &raw mut worklconv.mon_thousands_sep);
        /* mon_grouping is not text and does not require conversion */
        db_encoding_convert(encoding, &raw mut worklconv.positive_sign);
        db_encoding_convert(encoding, &raw mut worklconv.negative_sign);
    });
    if PG_CATCH(&mut pg_try) {
        free_struct_lconv(&raw mut worklconv);
        PG_RE_THROW();
    }
    PG_END_TRY(pg_try);

    /*
     * Everything is good, so save the results.
     */
    CurrentLocaleConv = worklconv;
    CurrentLocaleConvAllocated = true;
    CurrentLocaleConvValid = true;
    &raw mut CurrentLocaleConv
}

/* #ifdef WIN32 */
/*
 * On Windows, strftime() returns its output in encoding CP_ACP (the default
 * operating system codepage for the computer), which is likely different
 * from SERVER_ENCODING.  This is especially important in Japanese versions
 * of Windows which will use SJIS encoding, which we don't support as a
 * server encoding.
 *
 * So, instead of using strftime(), use wcsftime() to return the value in
 * wide characters (internally UTF16) and then convert to UTF8, which we
 * know how to handle directly.
 *
 * Note that this only affects the calls to strftime() in this file, which are
 * used to get the locale-aware strings. Other parts of the backend use
 * pg_strftime(), which isn't locale-aware and does not need to be replaced.
 */
#[cfg(windows)]
unsafe fn strftime_l_win32(
    dst: *mut c_char,
    dstlen: usize,
    format: *const c_char,
    tm: *const tm,
    locale: locale_t,
) -> usize {
    pg_func!(strftime_l_win32);
    let mut len: usize;
    let mut wformat: [wchar_t; 8] = [0; 8]; /* formats used below need 3 chars */
    let mut wbuf: [wchar_t; MAX_L10N_DATA] = [0; MAX_L10N_DATA];

    /*
     * Get a wchar_t version of the format string.  We only actually use
     * plain-ASCII formats in this file, so we can say that they're UTF8.
     */
    len = MultiByteToWideChar(
        CP_UTF8,
        0,
        format,
        -1,
        wformat.as_mut_ptr(),
        8, /* lengthof(wformat) */
    ) as usize;
    if len == 0 {
        elog!(
            ERROR,
            "could not convert format string from UTF-8: error code %lu",
            GetLastError()
        );
    }

    len = _wcsftime_l(
        wbuf.as_mut_ptr(),
        MAX_L10N_DATA,
        wformat.as_ptr(),
        tm,
        locale,
    );
    if len == 0 {
        /*
         * wcsftime failed, possibly because the result would not fit in
         * MAX_L10N_DATA.  Return 0 with the contents of dst unspecified.
         */
        return 0;
    }

    len = WideCharToMultiByte(
        CP_UTF8,
        0,
        wbuf.as_ptr(),
        len as c_int,
        dst,
        (dstlen - 1) as c_int,
        core::ptr::null(),
        null_mut(),
    ) as usize;
    if len == 0 {
        elog!(
            ERROR,
            "could not convert string to UTF-8: error code %lu",
            GetLastError()
        );
    }

    *dst.add(len) = b'\0' as c_char;

    len
}

/* redefine strftime_l() */
/* #define strftime_l(a,b,c,d,e) strftime_l_win32(a,b,c,d,e) */
#[cfg(windows)]
#[inline(always)]
unsafe fn strftime_l(
    a: *mut c_char,
    b: usize,
    c: *const c_char,
    d: *const tm,
    e: locale_t,
) -> usize {
    strftime_l_win32(a, b, c, d, e)
}
/* #endif (WIN32) */

/*
 * Subroutine for cache_locale_time().
 * Convert the given string from encoding "encoding" to the database
 * encoding, and store the result at *dst, replacing any previous value.
 */
unsafe fn cache_single_string(dst: *mut *mut c_char, src: *const c_char, encoding: c_int) {
    let ptr: *mut c_char;
    let olddst: *mut c_char;

    /* Convert the string to the database encoding, or validate it's OK */
    ptr = pg_any_to_server(src, strlen(src) as c_int, encoding);

    /* Store the string in long-lived storage, replacing any previous value */
    olddst = *dst;
    *dst = MemoryContextStrdup(TopMemoryContext, ptr);
    if !olddst.is_null() {
        pfree(olddst.cast::<c_void>());
    }

    /* Might as well clean up any palloc'd conversion result, too */
    if ptr.cast_const() != src {
        pfree(ptr.cast::<c_void>());
    }
}

/*
 * Update the lc_time localization cache variables if needed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cache_locale_time() {
    pg_func!(cache_locale_time);
    /* not initialized in C: every portion is written by strftime_l() */
    let mut buf: [c_char; (2 * 7 + 2 * 12) * MAX_L10N_DATA] = [0; (2 * 7 + 2 * 12) * MAX_L10N_DATA];
    let mut bufptr: *mut c_char;
    let timenow: time_t;
    let timeinfo: *mut tm;
    let mut timeinfobuf: MaybeUninit<tm> = MaybeUninit::uninit();
    let mut strftimefail: bool = false;
    /* assigned once on Windows */
    #[cfg_attr(windows, allow(unused_mut))]
    let mut encoding: c_int;
    let mut i: c_int;
    let locale: locale_t;

    /* did we do this already? */
    if CurrentLCTimeValid {
        return;
    }

    elog!(
        DEBUG3,
        "cache_locale_time() executed; locale: \"%s\"",
        locale_time
    );

    *errno() = ENOENT;
    /* #ifdef WIN32 */
    #[cfg(windows)]
    {
        locale = _create_locale(LC_ALL, locale_time);
        if locale.is_null() {
            _dosmaperr(GetLastError());
        }
    }
    /* #else */
    #[cfg(not(windows))]
    {
        locale = newlocale(LC_ALL_MASK, locale_time, null_mut());
    }
    /* #endif */
    if locale.is_null() {
        report_newlocale_failure(locale_time);
    }

    /* We use times close to current time as data for strftime(). */
    timenow = time(null_mut());
    timeinfo = gmtime_r(&raw const timenow, timeinfobuf.as_mut_ptr());

    /* Store the strftime results in MAX_L10N_DATA-sized portions of buf[] */
    bufptr = buf.as_mut_ptr();

    /*
     * MAX_L10N_DATA is sufficient buffer space for every known locale, and
     * POSIX defines no strftime() errors.  (Buffer space exhaustion is not an
     * error.)  An implementation might report errors (e.g. ENOMEM) by
     * returning 0 (or, less plausibly, a negative value) and setting errno.
     * Report errno just in case the implementation did that, but clear it in
     * advance of the calls so we don't emit a stale, unrelated errno.
     */
    *errno() = 0;

    /*
     * The C tests each strftime_l() result with "<= 0".  The result is a
     * size_t, so that is "== 0".
     */

    /* localized days */
    i = 0;
    while i < 7 {
        (*timeinfo).tm_wday = i;
        if strftime_l(bufptr, MAX_L10N_DATA as _, c"%a".as_ptr(), timeinfo, locale) == 0 {
            strftimefail = true;
        }
        bufptr = bufptr.add(MAX_L10N_DATA);
        if strftime_l(bufptr, MAX_L10N_DATA as _, c"%A".as_ptr(), timeinfo, locale) == 0 {
            strftimefail = true;
        }
        bufptr = bufptr.add(MAX_L10N_DATA);
        i += 1;
    }

    /* localized months */
    i = 0;
    while i < 12 {
        (*timeinfo).tm_mon = i;
        (*timeinfo).tm_mday = 1; /* make sure we don't have invalid date */
        if strftime_l(bufptr, MAX_L10N_DATA as _, c"%b".as_ptr(), timeinfo, locale) == 0 {
            strftimefail = true;
        }
        bufptr = bufptr.add(MAX_L10N_DATA);
        if strftime_l(bufptr, MAX_L10N_DATA as _, c"%B".as_ptr(), timeinfo, locale) == 0 {
            strftimefail = true;
        }
        bufptr = bufptr.add(MAX_L10N_DATA);
        i += 1;
    }

    /* #ifdef WIN32 */
    #[cfg(windows)]
    _free_locale(locale);
    /* #else */
    #[cfg(not(windows))]
    freelocale(locale);
    /* #endif */

    /*
     * At this point we've done our best to clean up, and can throw errors, or
     * call functions that might throw errors, with a clean conscience.
     */
    if strftimefail {
        elog!(ERROR, "strftime_l() failed");
    }

    /* #ifndef WIN32 */
    #[cfg(not(windows))]
    {
        /*
         * As in PGLC_localeconv(), we must convert strftime()'s output from the
         * encoding implied by LC_TIME to the database encoding.  If we can't
         * identify the LC_TIME encoding, just perform encoding validation.
         */
        encoding = pg_get_encoding_from_locale(locale_time, true);
        if encoding < 0 {
            encoding = PG_SQL_ASCII as c_int;
        }
    }
    /* #else */
    #[cfg(windows)]
    {
        /*
         * On Windows, strftime_win32() always returns UTF8 data, so convert from
         * that if necessary.
         */
        encoding = PG_UTF8 as c_int;
    }
    /* #endif (WIN32) */

    bufptr = buf.as_mut_ptr();

    /* localized days */
    i = 0;
    while i < 7 {
        cache_single_string(
            (&raw mut localized_abbrev_days)
                .cast::<*mut c_char>()
                .add(i as usize),
            bufptr,
            encoding,
        );
        bufptr = bufptr.add(MAX_L10N_DATA);
        cache_single_string(
            (&raw mut localized_full_days)
                .cast::<*mut c_char>()
                .add(i as usize),
            bufptr,
            encoding,
        );
        bufptr = bufptr.add(MAX_L10N_DATA);
        i += 1;
    }
    localized_abbrev_days[7] = null_mut();
    localized_full_days[7] = null_mut();

    /* localized months */
    i = 0;
    while i < 12 {
        cache_single_string(
            (&raw mut localized_abbrev_months)
                .cast::<*mut c_char>()
                .add(i as usize),
            bufptr,
            encoding,
        );
        bufptr = bufptr.add(MAX_L10N_DATA);
        cache_single_string(
            (&raw mut localized_full_months)
                .cast::<*mut c_char>()
                .add(i as usize),
            bufptr,
            encoding,
        );
        bufptr = bufptr.add(MAX_L10N_DATA);
        i += 1;
    }
    localized_abbrev_months[12] = null_mut();
    localized_full_months[12] = null_mut();

    CurrentLCTimeValid = true;
}

/* #if defined(WIN32) && defined(LC_MESSAGES) */
/*
 * Convert a Windows setlocale() argument to a Unix-style one.
 *
 * Regardless of platform, we install message catalogs under a Unix-style
 * LL[_CC][.ENCODING][@VARIANT] naming convention.  Only LC_MESSAGES settings
 * following that style will elicit localized interface strings.
 *
 * Before Visual Studio 2012 (msvcr110.dll), Windows setlocale() accepted "C"
 * (but not "c") and strings of the form <Language>[_<Country>][.<CodePage>],
 * case-insensitive.  setlocale() returns the fully-qualified form; for
 * example, setlocale("thaI") returns "Thai_Thailand.874".  Internally,
 * setlocale() and _create_locale() select a "locale identifier"[1] and store
 * it in an undocumented _locale_t field.  From that LCID, we can retrieve the
 * ISO 639 language and the ISO 3166 country.  Character encoding does not
 * matter, because the server and client encodings govern that.
 *
 * Windows Vista introduced the "locale name" concept[2], closely following
 * RFC 4646.  Locale identifiers are now deprecated.  Starting with Visual
 * Studio 2012, setlocale() accepts locale names in addition to the strings it
 * accepted historically.  It does not standardize them; setlocale("Th-tH")
 * returns "Th-tH".  setlocale(category, "") still returns a traditional
 * string.  Furthermore, msvcr110.dll changed the undocumented _locale_t
 * content to carry locale names instead of locale identifiers.
 *
 * Visual Studio 2015 should still be able to do the same as Visual Studio
 * 2012, but the declaration of locale_name is missing in _locale_t, causing
 * this code compilation to fail, hence this falls back instead on to
 * enumerating all system locales by using EnumSystemLocalesEx to find the
 * required locale name.  If the input argument is in Unix-style then we can
 * get ISO Locale name directly by using GetLocaleInfoEx() with LCType as
 * LOCALE_SNAME.
 *
 * This function returns a pointer to a static buffer bearing the converted
 * name or NULL if conversion fails.
 *
 * [1] https://docs.microsoft.com/en-us/windows/win32/intl/locale-identifiers
 * [2] https://docs.microsoft.com/en-us/windows/win32/intl/locale-names
 */

/*
 * Callback function for EnumSystemLocalesEx() in get_iso_localename().
 *
 * This function enumerates all system locales, searching for one that matches
 * an input with the format: <Language>[_<Country>], e.g.
 * English[_United States]
 *
 * The input is a three wchar_t array as an LPARAM. The first element is the
 * locale_name we want to match, the second element is an allocated buffer
 * where the Unix-style locale is copied if a match is found, and the third
 * element is the search status, 1 if a match was found, 0 otherwise.
 */
#[cfg(all(windows, ENABLE_NLS))]
unsafe extern "system" fn search_locale_enum(pStr: LPWSTR, dwFlags: DWORD, lparam: LPARAM) -> BOOL {
    let mut test_locale: [wchar_t; LOCALE_NAME_MAX_LENGTH as usize] =
        [0; LOCALE_NAME_MAX_LENGTH as usize];
    let argv: *mut *mut wchar_t;

    let _ = dwFlags;

    argv = lparam as *mut *mut wchar_t;
    **argv.add(2) = 0 as wchar_t;

    memset(
        test_locale.as_mut_ptr().cast::<c_void>(),
        0,
        size_of::<[wchar_t; LOCALE_NAME_MAX_LENGTH as usize]>(),
    );

    /* Get the name of the <Language> in English */
    if GetLocaleInfoEx(
        pStr,
        LOCALE_SENGLISHLANGUAGENAME,
        test_locale.as_mut_ptr(),
        LOCALE_NAME_MAX_LENGTH as c_int,
    ) != 0
    {
        /*
         * If the enumerated locale does not have a hyphen ("en") OR the
         * locale_name input does not have an underscore ("English"), we only
         * need to compare the <Language> tags.
         */
        if wcsrchr(pStr, b'-' as wchar_t).is_null()
            || wcsrchr(*argv.add(0), b'_' as wchar_t).is_null()
        {
            if _wcsicmp(*argv.add(0), test_locale.as_ptr()) == 0 {
                wcscpy(*argv.add(1), pStr);
                **argv.add(2) = 1 as wchar_t;
                return FALSE;
            }
        }
        /*
         * We have to compare a full <Language>_<Country> tag, so we append
         * the underscore and name of the country/region in English, e.g.
         * "English_United States".
         */
        else {
            let len: usize;

            wcscat(test_locale.as_mut_ptr(), [b'_' as wchar_t, 0].as_ptr());
            len = wcslen(test_locale.as_ptr());
            if GetLocaleInfoEx(
                pStr,
                LOCALE_SENGLISHCOUNTRYNAME,
                test_locale.as_mut_ptr().add(len),
                (LOCALE_NAME_MAX_LENGTH as usize - len) as c_int,
            ) != 0
            {
                if _wcsicmp(*argv.add(0), test_locale.as_ptr()) == 0 {
                    wcscpy(*argv.add(1), pStr);
                    **argv.add(2) = 1 as wchar_t;
                    return FALSE;
                }
            }
        }
    }

    TRUE
}

/*
 * This function converts a Windows locale name to an ISO formatted version
 * for Visual Studio 2015 or greater.
 *
 * Returns NULL, if no valid conversion was found.
 */
#[cfg(all(windows, ENABLE_NLS))]
unsafe fn get_iso_localename(winlocname: *const c_char) -> *mut c_char {
    let mut wc_locale_name: [wchar_t; LOCALE_NAME_MAX_LENGTH as usize] =
        [0; LOCALE_NAME_MAX_LENGTH as usize];
    let mut buffer: [wchar_t; LOCALE_NAME_MAX_LENGTH as usize] =
        [0; LOCALE_NAME_MAX_LENGTH as usize];
    static mut iso_lc_messages: [c_char; LOCALE_NAME_MAX_LENGTH as usize] =
        [0; LOCALE_NAME_MAX_LENGTH as usize];
    let period: *const c_char;
    let len: c_int;
    let mut ret_val: c_int;

    /*
     * Valid locales have the following syntax:
     * <Language>[_<Country>[.<CodePage>]]
     *
     * GetLocaleInfoEx can only take locale name without code-page and for the
     * purpose of this API the code-page doesn't matter.
     */
    period = strchr(winlocname, b'.' as c_int);
    if !period.is_null() {
        len = period.offset_from(winlocname) as c_int;
    } else {
        len = pg_mbstrlen(winlocname);
    }

    memset(
        wc_locale_name.as_mut_ptr().cast::<c_void>(),
        0,
        size_of::<[wchar_t; LOCALE_NAME_MAX_LENGTH as usize]>(),
    );
    memset(
        buffer.as_mut_ptr().cast::<c_void>(),
        0,
        size_of::<[wchar_t; LOCALE_NAME_MAX_LENGTH as usize]>(),
    );
    MultiByteToWideChar(
        CP_ACP,
        0,
        winlocname,
        len,
        wc_locale_name.as_mut_ptr(),
        LOCALE_NAME_MAX_LENGTH as c_int,
    );

    /*
     * If the lc_messages is already a Unix-style string, we have a direct
     * match with LOCALE_SNAME, e.g. en-US, en_US.
     */
    ret_val = GetLocaleInfoEx(
        wc_locale_name.as_ptr(),
        LOCALE_SNAME,
        buffer.as_mut_ptr(),
        LOCALE_NAME_MAX_LENGTH as c_int,
    );
    if ret_val == 0 {
        /*
         * Search for a locale in the system that matches language and country
         * name.
         */
        let mut argv: [*mut wchar_t; 3] = [null_mut(); 3];

        argv[0] = wc_locale_name.as_mut_ptr();
        argv[1] = buffer.as_mut_ptr();
        argv[2] = (&raw mut ret_val).cast::<wchar_t>();
        EnumSystemLocalesEx(
            Some(search_locale_enum),
            LOCALE_WINDOWS,
            argv.as_mut_ptr() as LPARAM,
            null_mut(),
        );
    }

    if ret_val != 0 {
        let rc: usize;
        let hyphen: *mut c_char;

        /* Locale names use only ASCII, any conversion locale suffices. */
        rc = wchar2char(
            (&raw mut iso_lc_messages).cast::<c_char>(),
            buffer.as_ptr(),
            size_of::<[c_char; LOCALE_NAME_MAX_LENGTH as usize]>(),
            null_mut(),
        );
        if rc == usize::MAX /* (size_t) -1 */ || rc == size_of::<[c_char; LOCALE_NAME_MAX_LENGTH as usize]>()
        {
            return null_mut();
        }

        /*
         * Since the message catalogs sit on a case-insensitive filesystem, we
         * need not standardize letter case here.  So long as we do not ship
         * message catalogs for which it would matter, we also need not
         * translate the script/variant portion, e.g.  uz-Cyrl-UZ to
         * uz_UZ@cyrillic.  Simply replace the hyphen with an underscore.
         */
        hyphen = strchr((&raw mut iso_lc_messages).cast::<c_char>(), b'-' as c_int);
        if !hyphen.is_null() {
            *hyphen = b'_' as c_char;
        }
        return (&raw mut iso_lc_messages).cast::<c_char>();
    }

    null_mut()
}

#[cfg(all(windows, ENABLE_NLS))]
unsafe fn IsoLocaleName(winlocname: *const c_char) -> *mut c_char {
    static mut iso_lc_messages: [c_char; LOCALE_NAME_MAX_LENGTH as usize] =
        [0; LOCALE_NAME_MAX_LENGTH as usize];

    if pg_strcasecmp(c"c".as_ptr(), winlocname) == 0
        || pg_strcasecmp(c"posix".as_ptr(), winlocname) == 0
    {
        strcpy((&raw mut iso_lc_messages).cast::<c_char>(), c"C".as_ptr());
        (&raw mut iso_lc_messages).cast::<c_char>()
    } else {
        get_iso_localename(winlocname)
    }
}

/* #endif (WIN32 && LC_MESSAGES) */

/*
 * Create a new pg_locale_t struct for the given collation oid.
 */
unsafe fn create_pg_locale(collid: Oid, context: MemoryContext) -> pg_locale_t {
    pg_func!(create_pg_locale);
    let tp: HeapTuple;
    let collform: Form_pg_collation;
    let result: pg_locale_t;
    let mut datum: Datum;
    let mut isnull: bool = false;

    tp = SearchSysCache1(COLLOID, ObjectIdGetDatum(collid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for collation %u", collid);
    }
    collform = GETSTRUCT(tp) as Form_pg_collation;

    if (*collform).collprovider as c_int == COLLPROVIDER_BUILTIN as c_int {
        result = create_pg_locale_builtin(collid, context);
    } else if (*collform).collprovider as c_int == COLLPROVIDER_ICU as c_int {
        result = create_pg_locale_icu(collid, context);
    } else if (*collform).collprovider as c_int == COLLPROVIDER_LIBC as c_int {
        result = create_pg_locale_libc(collid, context);
    } else {
        /* shouldn't happen */
        PGLOCALE_SUPPORT_ERROR!((*collform).collprovider);
    }

    (*result).is_default = false;

    Assert!(
        ((*result).collate_is_c && (*result).collate.is_null())
            || (!(*result).collate_is_c && !(*result).collate.is_null())
    );

    Assert!(
        ((*result).ctype_is_c && (*result).ctype.is_null())
            || (!(*result).ctype_is_c && !(*result).ctype.is_null())
    );

    datum = SysCacheGetAttr(
        COLLOID as c_int,
        tp,
        Anum_pg_collation_collversion as AttrNumber,
        &raw mut isnull,
    );
    if !isnull {
        let actual_versionstr: *mut c_char;
        let collversionstr: *mut c_char;

        collversionstr = TextDatumGetCString(datum);

        if (*collform).collprovider as c_int == COLLPROVIDER_LIBC as c_int {
            datum =
                SysCacheGetAttrNotNull(COLLOID, tp, Anum_pg_collation_collcollate as AttrNumber);
        } else {
            datum = SysCacheGetAttrNotNull(COLLOID, tp, Anum_pg_collation_colllocale as AttrNumber);
        }

        actual_versionstr =
            get_collation_actual_version((*collform).collprovider, TextDatumGetCString(datum));
        if actual_versionstr.is_null() {
            /*
             * This could happen when specifying a version in CREATE COLLATION
             * but the provider does not support versioning, or manually
             * creating a mess in the catalogs.
             */
            ereport!(
                ERROR,
                errmsg!(
                    "collation \"%s\" has no actual version, but a version was recorded",
                    NameStr(&raw const (*collform).collname)
                )
            );
        }

        if strcmp(actual_versionstr, collversionstr) != 0 {
            ereport!(
                WARNING,
                errmsg!(
                    "collation \"%s\" has version mismatch",
                    NameStr(&raw const (*collform).collname)
                ),
                errdetail!(
                    "The collation in the database was created using version %s, but the operating system provides version %s.",
                    collversionstr,
                    actual_versionstr
                ),
                errhint!(
                    "Rebuild all objects affected by this collation and run ALTER COLLATION %s REFRESH VERSION, or build PostgreSQL with the right library version.",
                    quote_qualified_identifier(
                        get_namespace_name((*collform).collnamespace),
                        NameStr(&raw const (*collform).collname)
                    )
                )
            );
        }
    }

    ReleaseSysCache(tp);

    result
}

/*
 * Initialize default_locale with database locale settings.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn init_database_collation() {
    pg_func!(init_database_collation);
    let tup: HeapTuple;
    let dbform: Form_pg_database;
    let result: pg_locale_t;

    Assert!(default_locale.is_null());

    /* Fetch our pg_database row normally, via syscache */
    tup = SearchSysCache1(DATABASEOID, ObjectIdGetDatum(MyDatabaseId));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for database %u", MyDatabaseId);
    }
    dbform = GETSTRUCT(tup) as Form_pg_database;

    if (*dbform).datlocprovider as c_int == COLLPROVIDER_BUILTIN as c_int {
        result = create_pg_locale_builtin(DEFAULT_COLLATION_OID as Oid, TopMemoryContext);
    } else if (*dbform).datlocprovider as c_int == COLLPROVIDER_ICU as c_int {
        result = create_pg_locale_icu(DEFAULT_COLLATION_OID as Oid, TopMemoryContext);
    } else if (*dbform).datlocprovider as c_int == COLLPROVIDER_LIBC as c_int {
        result = create_pg_locale_libc(DEFAULT_COLLATION_OID as Oid, TopMemoryContext);
    } else {
        /* shouldn't happen */
        PGLOCALE_SUPPORT_ERROR!((*dbform).datlocprovider);
    }

    (*result).is_default = true;

    Assert!(
        ((*result).collate_is_c && (*result).collate.is_null())
            || (!(*result).collate_is_c && !(*result).collate.is_null())
    );

    Assert!(
        ((*result).ctype_is_c && (*result).ctype.is_null())
            || (!(*result).ctype_is_c && !(*result).ctype.is_null())
    );

    ReleaseSysCache(tup);

    default_locale = result;
}

/*
 * Get database default locale.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_database_locale() -> pg_locale_t {
    pg_newlocale_from_collation(DEFAULT_COLLATION_OID as Oid)
}

/*
 * Create a pg_locale_t from a collation OID.  Results are cached for the
 * lifetime of the backend.  Thus, do not free the result with freelocale().
 *
 * For simplicity, we always generate COLLATE + CTYPE even though we
 * might only need one of them.  Since this is called only once per session,
 * it shouldn't cost much.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_newlocale_from_collation(collid: Oid) -> pg_locale_t {
    pg_func!(pg_newlocale_from_collation);
    let cache_entry: *mut collation_cache_entry;
    let mut found: bool = false;

    if collid == DEFAULT_COLLATION_OID as Oid {
        /* should not happen: init_database_collation() not yet run */
        if default_locale.is_null() {
            elog!(ERROR, "default locale not initialized");
        }

        return default_locale;
    }

    /*
     * Some callers expect C_COLLATION_OID to succeed even without catalog
     * access.
     */
    if collid == C_COLLATION_OID as Oid {
        return &raw mut c_locale;
    }

    if !OidIsValid(collid) {
        elog!(ERROR, "cache lookup failed for collation %u", collid);
    }

    AssertCouldGetRelation();

    if last_collation_cache_oid == collid {
        return last_collation_cache_locale;
    }

    if CollationCache.is_null() {
        CollationCacheContext = AllocSetContextCreate(
            TopMemoryContext,
            c"collation cache",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
        CollationCache = collation_cache_create(CollationCacheContext, 16, null_mut());
    }

    cache_entry = collation_cache_insert(CollationCache, collid, &raw mut found);
    if !found {
        /*
         * Make sure cache entry is marked invalid, in case we fail before
         * setting things.
         */
        (*cache_entry).locale = null_mut();
    }

    if (*cache_entry).locale.is_null() {
        (*cache_entry).locale = create_pg_locale(collid, CollationCacheContext);
    }

    last_collation_cache_oid = collid;
    last_collation_cache_locale = (*cache_entry).locale;

    (*cache_entry).locale
}

/*
 * Get provider-specific collation version string for the given collation from
 * the operating system/library.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_collation_actual_version(
    collprovider: c_char,
    collcollate: *const c_char,
) -> *mut c_char {
    let mut collversion: *mut c_char = null_mut();

    if collprovider as c_int == COLLPROVIDER_BUILTIN as c_int {
        collversion = get_collation_actual_version_builtin(collcollate);
    }
    /*
     * #ifdef USE_ICU: without ICU this branch's test is false, and its body
     * is not compiled, so the chain goes on to the libc test as in the C.
     */
    else if cfg!(USE_ICU) && collprovider as c_int == COLLPROVIDER_ICU as c_int {
        #[cfg(USE_ICU)]
        {
            collversion = get_collation_actual_version_icu(collcollate);
        }
    }
    /* #endif */
    else if collprovider as c_int == COLLPROVIDER_LIBC as c_int {
        collversion = get_collation_actual_version_libc(collcollate);
    }

    collversion
}

/* lowercasing/casefolding in C locale */
unsafe fn strlower_c(dst: *mut c_char, dstsize: usize, src: *const c_char, srclen: usize) -> usize {
    let mut i: usize;

    i = 0;
    while i < srclen && i < dstsize {
        *dst.add(i) = pg_ascii_tolower(*src.add(i) as c_uchar) as c_char;
        i += 1;
    }
    if i < dstsize {
        *dst.add(i) = b'\0' as c_char;
    }
    srclen
}

/* titlecasing in C locale */
unsafe fn strtitle_c(dst: *mut c_char, dstsize: usize, src: *const c_char, srclen: usize) -> usize {
    let mut wasalnum: bool = false;
    let mut i: usize;

    i = 0;
    while i < srclen && i < dstsize {
        let c: c_char = *src.add(i);

        if wasalnum {
            *dst.add(i) = pg_ascii_tolower(c as c_uchar) as c_char;
        } else {
            *dst.add(i) = pg_ascii_toupper(c as c_uchar) as c_char;
        }

        wasalnum = (c >= b'0' as c_char && c <= b'9' as c_char)
            || (c >= b'A' as c_char && c <= b'Z' as c_char)
            || (c >= b'a' as c_char && c <= b'z' as c_char);
        i += 1;
    }
    if i < dstsize {
        *dst.add(i) = b'\0' as c_char;
    }
    srclen
}

/* uppercasing in C locale */
unsafe fn strupper_c(dst: *mut c_char, dstsize: usize, src: *const c_char, srclen: usize) -> usize {
    let mut i: usize;

    i = 0;
    while i < srclen && i < dstsize {
        *dst.add(i) = pg_ascii_toupper(*src.add(i) as c_uchar) as c_char;
        i += 1;
    }
    if i < dstsize {
        *dst.add(i) = b'\0' as c_char;
    }
    srclen
}

/*
 * pg_strlower()
 *
 * Convert src to lowercase, and return the result length (not including
 * terminating NUL).
 *
 * Lowercasing is intended for human-readable display.  If the goal is to
 * convert to a canonical caseless form, see pg_strfold().
 *
 * src must be in the database encoding with no embedded NULs.  If dstsize is
 * zero, dst may be NULL, which is useful for calculating the required buffer
 * size before allocating.
 *
 * If the result length is less than dstsize, the NUL-terminated result is
 * stored in dst.  Otherwise, the contents of dst are undefined, and the
 * caller should use the return value to resize the buffer and retry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strlower(
    dst: *mut c_char,
    dstsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    if (*locale).ctype.is_null() {
        strlower_c(dst, dstsize, src, srclen)
    } else {
        (*(*locale).ctype).strlower.unwrap_unchecked()(dst, dstsize, src, srclen, locale)
    }
}

/*
 * pg_strtitle()
 *
 * Convert src to titlecase, and return the result length (not including
 * terminating NUL).
 *
 * Titlecasing is intended for human-readable display.  A titlecase string has
 * the initial letter of each word uppercased (or changed to a special
 * titlecase form, if available), and all other characters lowercased.  Used
 * to implement the SQL INITCAP() function.
 *
 * src must be in the database encoding with no embedded NULs.  If dstsize is
 * zero, dst may be NULL, which is useful for calculating the required buffer
 * size before allocating.
 *
 * If the result length is less than dstsize, the NUL-terminated result is
 * stored in dst.  Otherwise, the contents of dst are undefined, and the
 * caller should use the return value to resize the buffer and retry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strtitle(
    dst: *mut c_char,
    dstsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    if (*locale).ctype.is_null() {
        strtitle_c(dst, dstsize, src, srclen)
    } else {
        (*(*locale).ctype).strtitle.unwrap_unchecked()(dst, dstsize, src, srclen, locale)
    }
}

/*
 * pg_strupper()
 *
 * Convert src to uppercase, and return the result length (not including
 * terminating NUL).
 *
 * Uppercasing is intended for human-readable display.  If the goal is to
 * convert to a canonical caseless form, see pg_strfold().
 *
 * src must be in the database encoding with no embedded NULs.  If dstsize is
 * zero, dst may be NULL, which is useful for calculating the required buffer
 * size before allocating.
 *
 * If the result length is less than dstsize, the NUL-terminated result is
 * stored in dst.  Otherwise, the contents of dst are undefined, and the
 * caller should use the return value to resize the buffer and retry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strupper(
    dst: *mut c_char,
    dstsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    if (*locale).ctype.is_null() {
        strupper_c(dst, dstsize, src, srclen)
    } else {
        (*(*locale).ctype).strupper.unwrap_unchecked()(dst, dstsize, src, srclen, locale)
    }
}

/*
 * pg_strfold()
 *
 * Casefold src, and return the result length (not including terminating
 * NUL).
 *
 * Casefolding produces a canonical string such that, iff the casefolded
 * strings are equal, the original strings are a case-insensitive match (the
 * strength of this guarantee depends on normalization, provider and locale).
 * In practice the result is similar to lowercasing, but the purpose is
 * different: lowercasing is for human-readable display; whereas casefolding
 * is meant to canonicalize complex mappings reliably without regard for
 * display.  Unicode guarantees that casefolding is stable across versions if
 * the original string consists only of assigned code points.
 *
 * src must be in the database encoding with no embedded NULs.  If dstsize is
 * zero, dst may be NULL, which is useful for calculating the required buffer
 * size before allocating.
 *
 * If the result length is less than dstsize, the NUL-terminated result is
 * stored in dst.  Otherwise, the contents of dst are undefined, and the
 * caller should use the return value to resize the buffer and retry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strfold(
    dst: *mut c_char,
    dstsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    /* in the C locale, casefolding is the same as lowercasing */
    if (*locale).ctype.is_null() {
        strlower_c(dst, dstsize, src, srclen)
    } else {
        (*(*locale).ctype).strfold.unwrap_unchecked()(dst, dstsize, src, srclen, locale)
    }
}

/*
 * pg_strcoll
 *
 * Like pg_strncoll for NUL-terminated input strings.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strcoll(
    arg1: *const c_char,
    arg2: *const c_char,
    locale: pg_locale_t,
) -> c_int {
    if (*locale).collate.is_null() {
        strcmp(arg1, arg2)
    } else {
        (*(*locale).collate).strcoll.unwrap_unchecked()(arg1, arg2, locale)
    }
}

/*
 * pg_strncoll
 *
 * Compare strings according to the given locale.
 *
 * Strings must be encoded in the database encoding with no embedded NULs.
 *
 * The caller is responsible for breaking ties if the collation is
 * deterministic; this maintains consistency with pg_strnxfrm(), which cannot
 * easily account for deterministic collations.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strncoll(
    arg1: *const c_char,
    len1: usize,
    arg2: *const c_char,
    len2: usize,
    locale: pg_locale_t,
) -> c_int {
    if (*locale).collate.is_null() {
        let mut result: c_int = memcmp(
            arg1.cast::<c_void>(),
            arg2.cast::<c_void>(),
            Min(len1, len2),
        );

        if (result == 0) && (len1 != len2) {
            result = if len1 < len2 { -1 } else { 1 };
        }
        result
    } else {
        (*(*locale).collate).strncoll.unwrap_unchecked()(arg1, len1, arg2, len2, locale)
    }
}

/*
 * Return true if the locale supports pg_strxfrm() and pg_strnxfrm();
 * otherwise false.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strxfrm_enabled(locale: pg_locale_t) -> bool {
    if (*locale).collate.is_null() {
        return true;
    }

    /*
     * locale->collate->strnxfrm is still a required method, even if it may
     * have the wrong behavior, because the planner uses it for estimates in
     * some cases.
     */
    (*(*locale).collate).strxfrm_is_safe
}

/*
 * pg_strxfrm
 *
 * Like pg_strnxfrm for a NUL-terminated input string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strxfrm(
    dest: *mut c_char,
    src: *const c_char,
    destsize: usize,
    locale: pg_locale_t,
) -> usize {
    if (*locale).collate.is_null() {
        pg_strnxfrm(dest, destsize, src, strlen(src), locale)
    } else {
        (*(*locale).collate).strxfrm.unwrap_unchecked()(dest, destsize, src, locale)
    }
}

/*
 * pg_strnxfrm
 *
 * Transforms 'src' to a nul-terminated string stored in 'dest' such that
 * ordinary strcmp() on transformed strings is equivalent to pg_strcoll() on
 * untransformed strings.
 *
 * String must be encoded in the database encoding with no embedded NULs.  If
 * 'destsize' is zero, 'dest' may be NULL.
 *
 * Not all providers support pg_strnxfrm() safely. The caller should check
 * pg_strxfrm_enabled() first, otherwise this function may return wrong
 * results or an error.
 *
 * Returns the number of bytes needed (NB: or more; see comments above
 * strnxfrm_libc()) to store the transformed string, excluding the terminating
 * nul byte. If the value returned is 'destsize' or greater, the resulting
 * contents of 'dest' are undefined, and the caller should use the return
 * value to resize the buffer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strnxfrm(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    if (*locale).collate.is_null() {
        if destsize > srclen {
            memcpy(dest.cast::<c_void>(), src.cast::<c_void>(), srclen);
            *dest.add(srclen) = b'\0' as c_char;
        }

        return srclen;
    }
    (*(*locale).collate).strnxfrm.unwrap_unchecked()(dest, destsize, src, srclen, locale)
}

/*
 * Return true if the locale supports pg_strxfrm_prefix() and
 * pg_strnxfrm_prefix(); otherwise false.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strxfrm_prefix_enabled(locale: pg_locale_t) -> bool {
    if (*locale).collate.is_null() {
        true
    } else {
        (*(*locale).collate).strnxfrm_prefix.is_some()
    }
}

/*
 * pg_strxfrm_prefix
 *
 * Like pg_strnxfrm_prefix for a NUL-terminated input string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strxfrm_prefix(
    dest: *mut c_char,
    src: *const c_char,
    destsize: usize,
    locale: pg_locale_t,
) -> usize {
    if (*locale).collate.is_null() {
        pg_strnxfrm_prefix(dest, destsize, src, strlen(src), locale)
    } else {
        (*(*locale).collate).strxfrm_prefix.unwrap_unchecked()(dest, destsize, src, locale)
    }
}

/*
 * pg_strnxfrm_prefix
 *
 * Transforms 'src' to a byte sequence stored in 'dest' such that ordinary
 * memcmp() on the byte sequence is equivalent to pg_strncoll() on
 * untransformed strings. The result is not nul-terminated.
 *
 * String must be encoded in the database encoding with no embedded NULs. If
 * destsize is zero, dest may be NULL.
 *
 * Not all providers support pg_strnxfrm_prefix() safely. The caller must
 * check pg_strxfrm_prefix_enabled() first.
 *
 * If destsize is not large enough to hold the resulting byte sequence, stores
 * only the first destsize bytes in 'dest'. Returns the number of bytes
 * actually copied to 'dest'.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strnxfrm_prefix(
    dest: *mut c_char,
    destsize: usize,
    src: *const c_char,
    srclen: usize,
    locale: pg_locale_t,
) -> usize {
    if (*locale).collate.is_null() {
        let len: usize = Min(srclen, destsize);

        if destsize > 0 {
            memcpy(dest.cast::<c_void>(), src.cast::<c_void>(), len);
        }
        len
    } else {
        (*(*locale).collate).strnxfrm_prefix.unwrap_unchecked()(dest, destsize, src, srclen, locale)
    }
}

/*
 * pg_iswdigit(), pg_iswalpha(), etc.
 *
 * Character semantics for pattern-matching.  Uses pg_wchar, which is an
 * encoding-dependent value, which may or may not be equivalent to a code
 * point.
 *
 * For case-mapping an entire string, use pg_strlower(), etc., instead.
 * String based functions can handle one-to-many and context-sensitive
 * mappings.
 */

/*
 * pg_char_properties[wc] for the C-locale branches below, which index it
 * only after testing wc <= 127: the unsigned char promoted to int, as the
 * C's & with a PG_IS* bit promotes it.
 */
#[inline(always)]
fn char_properties(wc: pg_wchar) -> c_int {
    pg_char_properties[wc as usize] as c_int
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_iswdigit(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if (*locale).ctype.is_null() {
        wc <= 127 as pg_wchar && (char_properties(wc) & PG_ISDIGIT) != 0
    } else {
        (*(*locale).ctype).wc_isdigit.unwrap_unchecked()(wc, locale)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_iswalpha(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if (*locale).ctype.is_null() {
        wc <= 127 as pg_wchar && (char_properties(wc) & PG_ISALPHA) != 0
    } else {
        (*(*locale).ctype).wc_isalpha.unwrap_unchecked()(wc, locale)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_iswalnum(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if (*locale).ctype.is_null() {
        wc <= 127 as pg_wchar && (char_properties(wc) & PG_ISALNUM) != 0
    } else {
        (*(*locale).ctype).wc_isalnum.unwrap_unchecked()(wc, locale)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_iswupper(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if (*locale).ctype.is_null() {
        wc <= 127 as pg_wchar && (char_properties(wc) & PG_ISUPPER) != 0
    } else {
        (*(*locale).ctype).wc_isupper.unwrap_unchecked()(wc, locale)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_iswlower(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if (*locale).ctype.is_null() {
        wc <= 127 as pg_wchar && (char_properties(wc) & PG_ISLOWER) != 0
    } else {
        (*(*locale).ctype).wc_islower.unwrap_unchecked()(wc, locale)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_iswgraph(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if (*locale).ctype.is_null() {
        wc <= 127 as pg_wchar && (char_properties(wc) & PG_ISGRAPH) != 0
    } else {
        (*(*locale).ctype).wc_isgraph.unwrap_unchecked()(wc, locale)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_iswprint(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if (*locale).ctype.is_null() {
        wc <= 127 as pg_wchar && (char_properties(wc) & PG_ISPRINT) != 0
    } else {
        (*(*locale).ctype).wc_isprint.unwrap_unchecked()(wc, locale)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_iswpunct(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if (*locale).ctype.is_null() {
        wc <= 127 as pg_wchar && (char_properties(wc) & PG_ISPUNCT) != 0
    } else {
        (*(*locale).ctype).wc_ispunct.unwrap_unchecked()(wc, locale)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_iswspace(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if (*locale).ctype.is_null() {
        wc <= 127 as pg_wchar && (char_properties(wc) & PG_ISSPACE) != 0
    } else {
        (*(*locale).ctype).wc_isspace.unwrap_unchecked()(wc, locale)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_iswxdigit(wc: pg_wchar, locale: pg_locale_t) -> bool {
    if (*locale).ctype.is_null() {
        wc <= 127 as pg_wchar
            && ((char_properties(wc) & PG_ISDIGIT) != 0
                || ((wc >= b'A' as pg_wchar && wc <= b'F' as pg_wchar)
                    || (wc >= b'a' as pg_wchar && wc <= b'f' as pg_wchar)))
    } else {
        (*(*locale).ctype).wc_isxdigit.unwrap_unchecked()(wc, locale)
    }
}

/*
 * Is the character potentially case-varying? Used by ILIKE to extract a
 * prefix suitable for an index search. Safe to return true if the character
 * can't be easily classified.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_iswcased(wc: pg_wchar, locale: pg_locale_t) -> bool {
    /* for the C locale, Cased and Alpha are equivalent */
    if (*locale).ctype.is_null() {
        wc <= 127 as pg_wchar && (char_properties(wc) & PG_ISALPHA) != 0
    } else {
        (*(*locale).ctype).wc_iscased.unwrap_unchecked()(wc, locale)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_towupper(wc: pg_wchar, locale: pg_locale_t) -> pg_wchar {
    if (*locale).ctype.is_null() {
        if wc <= 127 as pg_wchar {
            return pg_ascii_toupper(wc as c_uchar) as pg_wchar;
        }
        wc
    } else {
        (*(*locale).ctype).wc_toupper.unwrap_unchecked()(wc, locale)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_towlower(wc: pg_wchar, locale: pg_locale_t) -> pg_wchar {
    if (*locale).ctype.is_null() {
        if wc <= 127 as pg_wchar {
            return pg_ascii_tolower(wc as c_uchar) as pg_wchar;
        }
        wc
    } else {
        (*(*locale).ctype).wc_tolower.unwrap_unchecked()(wc, locale)
    }
}

/* version of Unicode used by ICU */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_icu_unicode_version() -> *const c_char {
    /* #ifdef USE_ICU */
    #[cfg(USE_ICU)]
    return U_UNICODE_VERSION.as_ptr();
    /* #else */
    #[cfg(not(USE_ICU))]
    return core::ptr::null();
    /* #endif */
}

/*
 * Return required encoding ID for the given locale, or -1 if any encoding is
 * valid for the locale.
 */
#[unsafe(no_mangle)]
#[allow(clippy::if_same_then_else)] /* as the C has it */
pub unsafe extern "C" fn builtin_locale_encoding(locale: *const c_char) -> c_int {
    pg_func!(builtin_locale_encoding);
    if strcmp(locale, c"C".as_ptr()) == 0 {
        return -1;
    } else if strcmp(locale, c"C.UTF-8".as_ptr()) == 0 {
        return PG_UTF8 as c_int;
    } else if strcmp(locale, c"PG_UNICODE_FAST".as_ptr()) == 0 {
        return PG_UTF8 as c_int;
    }

    ereport!(
        ERROR,
        errcode(ERRCODE_WRONG_OBJECT_TYPE),
        errmsg!("invalid locale name \"%s\" for builtin provider", locale)
    );

    /* return 0; keep compiler quiet: unreachable here */
}

/*
 * Validate the locale and encoding combination, and return the canonical form
 * of the locale name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn builtin_validate_locale(
    encoding: c_int,
    locale: *const c_char,
) -> *const c_char {
    pg_func!(builtin_validate_locale);
    let mut canonical_name: *const c_char = core::ptr::null();
    let required_encoding: c_int;

    if strcmp(locale, c"C".as_ptr()) == 0 {
        canonical_name = c"C".as_ptr();
    } else if strcmp(locale, c"C.UTF-8".as_ptr()) == 0 || strcmp(locale, c"C.UTF8".as_ptr()) == 0 {
        canonical_name = c"C.UTF-8".as_ptr();
    } else if strcmp(locale, c"PG_UNICODE_FAST".as_ptr()) == 0 {
        canonical_name = c"PG_UNICODE_FAST".as_ptr();
    }

    if canonical_name.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("invalid locale name \"%s\" for builtin provider", locale)
        );
    }

    required_encoding = builtin_locale_encoding(canonical_name);
    if required_encoding >= 0 && encoding != required_encoding {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "encoding \"%s\" does not match locale \"%s\"",
                pg_encoding_to_char(encoding),
                locale
            )
        );
    }

    canonical_name
}

/*
 * Return the BCP47 language tag representation of the requested locale.
 *
 * This function should be called before passing the string to ucol_open(),
 * because conversion to a language tag also performs "level 2
 * canonicalization". In addition to producing a consistent format, level 2
 * canonicalization is able to more accurately interpret different input
 * locale string formats, such as POSIX and .NET IDs.
 */
#[unsafe(no_mangle)]
#[cfg_attr(not(USE_ICU), allow(unused_variables))]
pub unsafe extern "C" fn icu_language_tag(loc_str: *const c_char, elevel: c_int) -> *mut c_char {
    pg_func!(icu_language_tag);
    /* #ifdef USE_ICU */
    #[cfg(USE_ICU)]
    {
        let mut status: UErrorCode;
        let mut langtag: *mut c_char;
        let mut buflen: usize = 32; /* arbitrary starting buffer size */
        let strict: bool = true;

        /*
         * A BCP47 language tag doesn't have a clearly-defined upper limit (cf.
         * RFC5646 section 4.4). Additionally, in older ICU versions,
         * uloc_toLanguageTag() doesn't always return the ultimate length on the
         * first call, necessitating a loop.
         */
        langtag = palloc(buflen).cast::<c_char>();
        loop {
            status = U_ZERO_ERROR;
            uloc_toLanguageTag(
                loc_str,
                langtag,
                buflen as i32,
                strict as UBool,
                &raw mut status,
            );

            /* try again if the buffer is not large enough */
            if (status == U_BUFFER_OVERFLOW_ERROR || status == U_STRING_NOT_TERMINATED_WARNING)
                && buflen < MaxAllocSize
            {
                buflen = Min(buflen * 2, MaxAllocSize);
                langtag = repalloc(langtag.cast::<c_void>(), buflen).cast::<c_char>();
                continue;
            }

            break;
        }

        if U_FAILURE(status) {
            pfree(langtag.cast::<c_void>());

            if elevel > 0 {
                ereport!(
                    elevel,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "could not convert locale name \"%s\" to language tag: %s",
                        loc_str,
                        u_errorName(status)
                    )
                );
            }
            return null_mut();
        }

        langtag
    }
    /* #else (not USE_ICU) */
    #[cfg(not(USE_ICU))]
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("ICU is not supported in this build")
        );
        /* return NULL; keep compiler quiet: unreachable here */
    }
    /* #endif */ /* not USE_ICU */
}

/*
 * Perform best-effort check that the locale is a valid one.
 */
#[unsafe(no_mangle)]
#[cfg_attr(not(USE_ICU), allow(unused_variables))]
pub unsafe extern "C" fn icu_validate_locale(loc_str: *const c_char) {
    pg_func!(icu_validate_locale);
    /* #ifdef USE_ICU */
    #[cfg(USE_ICU)]
    {
        let collator: *mut UCollator;
        let mut status: UErrorCode;
        let mut lang: [c_char; ULOC_LANG_CAPACITY as usize] = [0; ULOC_LANG_CAPACITY as usize];
        let mut found: bool = false;
        let mut elevel: c_int = icu_validation_level;

        /* no validation */
        if elevel < 0 {
            return;
        }

        /* downgrade to WARNING during pg_upgrade */
        if IsBinaryUpgrade && elevel > WARNING {
            elevel = WARNING;
        }

        /* validate that we can extract the language */
        status = U_ZERO_ERROR;
        uloc_getLanguage(
            loc_str,
            lang.as_mut_ptr(),
            ULOC_LANG_CAPACITY,
            &raw mut status,
        );
        if U_FAILURE(status) || status == U_STRING_NOT_TERMINATED_WARNING {
            ereport!(
                elevel,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "could not get language from ICU locale \"%s\": %s",
                    loc_str,
                    u_errorName(status)
                ),
                errhint!(
                    "To disable ICU locale validation, set the parameter \"%s\" to \"%s\".",
                    c"icu_validation_level".as_ptr(),
                    c"disabled".as_ptr()
                )
            );
            return;
        }

        /* check for special language name */
        if strcmp(lang.as_ptr(), c"".as_ptr()) == 0
            || strcmp(lang.as_ptr(), c"root".as_ptr()) == 0
            || strcmp(lang.as_ptr(), c"und".as_ptr()) == 0
        {
            found = true;
        }

        /* search for matching language within ICU */
        let mut i: i32 = 0;
        while !found && i < uloc_countAvailable() {
            let otherloc: *const c_char = uloc_getAvailable(i);
            let mut otherlang: [c_char; ULOC_LANG_CAPACITY as usize] =
                [0; ULOC_LANG_CAPACITY as usize];

            status = U_ZERO_ERROR;
            uloc_getLanguage(
                otherloc,
                otherlang.as_mut_ptr(),
                ULOC_LANG_CAPACITY,
                &raw mut status,
            );
            if U_FAILURE(status) || status == U_STRING_NOT_TERMINATED_WARNING {
                i += 1;
                continue;
            }

            if strcmp(lang.as_ptr(), otherlang.as_ptr()) == 0 {
                found = true;
            }
            i += 1;
        }

        if !found {
            ereport!(
                elevel,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "ICU locale \"%s\" has unknown language \"%s\"",
                    loc_str,
                    lang.as_ptr()
                ),
                errhint!(
                    "To disable ICU locale validation, set the parameter \"%s\" to \"%s\".",
                    c"icu_validation_level".as_ptr(),
                    c"disabled".as_ptr()
                )
            );
        }

        /* check that it can be opened */
        collator = pg_ucol_open(loc_str);
        ucol_close(collator);
    }
    /* #else (not USE_ICU) */
    #[cfg(not(USE_ICU))]
    {
        /* could get here if a collation was created by a build with ICU */
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("ICU is not supported in this build")
        );
    }
    /* #endif */ /* not USE_ICU */
}
