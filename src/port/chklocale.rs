/*-------------------------------------------------------------------------
 *
 * chklocale.rs
 *		Functions for handling locale-related info
 *
 *
 * Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/port/chklocale.rs
 *
 * Ported from chklocale.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

/* #ifndef FRONTEND: postgres.h */
/* #else */
// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
/* #endif */

use core::ffi::{CStr, c_char, c_int, c_void};
use core::ptr::null;
#[cfg(not(windows))]
use core::ptr::null_mut;

#[cfg(not(windows))]
use pg_sys::libc::CODESET;
#[cfg(target_os = "macos")]
use pg_sys::libc::strlen;
use pg_sys::*;

/* #ifndef WIN32: <langinfo.h> (nl_langinfo_l(), CODESET) */

/* mb/pg_wchar.h */

pg_check_decl!(pg_get_encoding_from_locale(_, _));
#[cfg(windows)]
pg_check_decl!(pg_codepage_to_encoding(_));

/*
 * This table needs to recognize all the CODESET spellings for supported
 * backend encodings, as well as frontend-only encodings where possible
 * (the latter case is currently only needed for initdb to recognize
 * error situations).  On Windows, we rely on entries for codepage
 * numbers (CPnnn).
 *
 * Note that we search the table with pg_strcasecmp(), so variant
 * capitalizations don't need their own entries.
 */
struct encoding_match {
    pg_enc_code: pg_enc,
    system_enc_name: *const c_char,
}

/* An initializer {code, "name"} of the table below. */
const fn em(pg_enc_code: pg_enc, system_enc_name: &CStr) -> encoding_match {
    encoding_match {
        pg_enc_code,
        system_enc_name: system_enc_name.as_ptr(),
    }
}

static encoding_match_list: StaticConst<[encoding_match; 111]> = StaticConst([
    em(PG_EUC_JP, c"EUC-JP"),
    em(PG_EUC_JP, c"eucJP"),
    em(PG_EUC_JP, c"IBM-eucJP"),
    em(PG_EUC_JP, c"sdeckanji"),
    em(PG_EUC_JP, c"CP20932"),
    em(PG_EUC_CN, c"EUC-CN"),
    em(PG_EUC_CN, c"eucCN"),
    em(PG_EUC_CN, c"IBM-eucCN"),
    em(PG_EUC_CN, c"GB2312"),
    em(PG_EUC_CN, c"dechanzi"),
    em(PG_EUC_CN, c"CP20936"),
    em(PG_EUC_KR, c"EUC-KR"),
    em(PG_EUC_KR, c"eucKR"),
    em(PG_EUC_KR, c"IBM-eucKR"),
    em(PG_EUC_KR, c"deckorean"),
    em(PG_EUC_KR, c"5601"),
    em(PG_EUC_KR, c"CP51949"),
    em(PG_EUC_TW, c"EUC-TW"),
    em(PG_EUC_TW, c"eucTW"),
    em(PG_EUC_TW, c"IBM-eucTW"),
    em(PG_EUC_TW, c"cns11643"),
    /* No codepage for EUC-TW ? */
    em(PG_UTF8, c"UTF-8"),
    em(PG_UTF8, c"utf8"),
    em(PG_UTF8, c"CP65001"),
    em(PG_LATIN1, c"ISO-8859-1"),
    em(PG_LATIN1, c"ISO8859-1"),
    em(PG_LATIN1, c"iso88591"),
    em(PG_LATIN1, c"CP28591"),
    em(PG_LATIN2, c"ISO-8859-2"),
    em(PG_LATIN2, c"ISO8859-2"),
    em(PG_LATIN2, c"iso88592"),
    em(PG_LATIN2, c"CP28592"),
    em(PG_LATIN3, c"ISO-8859-3"),
    em(PG_LATIN3, c"ISO8859-3"),
    em(PG_LATIN3, c"iso88593"),
    em(PG_LATIN3, c"CP28593"),
    em(PG_LATIN4, c"ISO-8859-4"),
    em(PG_LATIN4, c"ISO8859-4"),
    em(PG_LATIN4, c"iso88594"),
    em(PG_LATIN4, c"CP28594"),
    em(PG_LATIN5, c"ISO-8859-9"),
    em(PG_LATIN5, c"ISO8859-9"),
    em(PG_LATIN5, c"iso88599"),
    em(PG_LATIN5, c"CP28599"),
    em(PG_LATIN6, c"ISO-8859-10"),
    em(PG_LATIN6, c"ISO8859-10"),
    em(PG_LATIN6, c"iso885910"),
    em(PG_LATIN7, c"ISO-8859-13"),
    em(PG_LATIN7, c"ISO8859-13"),
    em(PG_LATIN7, c"iso885913"),
    em(PG_LATIN8, c"ISO-8859-14"),
    em(PG_LATIN8, c"ISO8859-14"),
    em(PG_LATIN8, c"iso885914"),
    em(PG_LATIN9, c"ISO-8859-15"),
    em(PG_LATIN9, c"ISO8859-15"),
    em(PG_LATIN9, c"iso885915"),
    em(PG_LATIN9, c"CP28605"),
    em(PG_LATIN10, c"ISO-8859-16"),
    em(PG_LATIN10, c"ISO8859-16"),
    em(PG_LATIN10, c"iso885916"),
    em(PG_KOI8R, c"KOI8-R"),
    em(PG_KOI8R, c"CP20866"),
    em(PG_KOI8U, c"KOI8-U"),
    em(PG_KOI8U, c"CP21866"),
    em(PG_WIN866, c"CP866"),
    em(PG_WIN874, c"CP874"),
    em(PG_WIN1250, c"CP1250"),
    em(PG_WIN1251, c"CP1251"),
    em(PG_WIN1251, c"ansi-1251"),
    em(PG_WIN1252, c"CP1252"),
    em(PG_WIN1253, c"CP1253"),
    em(PG_WIN1254, c"CP1254"),
    em(PG_WIN1255, c"CP1255"),
    em(PG_WIN1256, c"CP1256"),
    em(PG_WIN1257, c"CP1257"),
    em(PG_WIN1258, c"CP1258"),
    em(PG_ISO_8859_5, c"ISO-8859-5"),
    em(PG_ISO_8859_5, c"ISO8859-5"),
    em(PG_ISO_8859_5, c"iso88595"),
    em(PG_ISO_8859_5, c"CP28595"),
    em(PG_ISO_8859_6, c"ISO-8859-6"),
    em(PG_ISO_8859_6, c"ISO8859-6"),
    em(PG_ISO_8859_6, c"iso88596"),
    em(PG_ISO_8859_6, c"CP28596"),
    em(PG_ISO_8859_7, c"ISO-8859-7"),
    em(PG_ISO_8859_7, c"ISO8859-7"),
    em(PG_ISO_8859_7, c"iso88597"),
    em(PG_ISO_8859_7, c"CP28597"),
    em(PG_ISO_8859_8, c"ISO-8859-8"),
    em(PG_ISO_8859_8, c"ISO8859-8"),
    em(PG_ISO_8859_8, c"iso88598"),
    em(PG_ISO_8859_8, c"CP28598"),
    em(PG_SJIS, c"SJIS"),
    em(PG_SJIS, c"PCK"),
    em(PG_SJIS, c"CP932"),
    em(PG_SJIS, c"SHIFT_JIS"),
    em(PG_BIG5, c"BIG5"),
    em(PG_BIG5, c"BIG5HKSCS"),
    em(PG_BIG5, c"Big5-HKSCS"),
    em(PG_BIG5, c"CP950"),
    em(PG_GBK, c"GBK"),
    em(PG_GBK, c"CP936"),
    em(PG_UHC, c"UHC"),
    em(PG_UHC, c"CP949"),
    em(PG_JOHAB, c"JOHAB"),
    em(PG_JOHAB, c"CP1361"),
    em(PG_GB18030, c"GB18030"),
    em(PG_GB18030, c"CP54936"),
    em(PG_SHIFT_JIS_2004, c"SJIS_2004"),
    em(PG_SQL_ASCII, c"US-ASCII"),
    encoding_match {
        pg_enc_code: PG_SQL_ASCII,
        system_enc_name: null(),
    }, /* end marker */
]);

/* #ifdef WIN32 */
/*
 * On Windows, use CP<code page number> instead of CODESET.
 *
 * This routine uses GetLocaleInfoEx() to parse short locale names like
 * "de-DE", "fr-FR", etc.  If those cannot be parsed correctly process falls
 * back to the pre-VS-2010 manual parsing done with using
 * <Language>_<Country>.<CodePage> as a base.
 *
 * Returns a malloc()'d string for the caller to free.
 */
#[cfg(windows)]
unsafe fn win32_get_codeset(ctype: *const c_char) -> *mut c_char {
    let mut r: *mut c_char = core::ptr::null_mut();
    let mut codepage: *const c_char;
    let mut cp: uint32 = 0; /* uninitialized in the C */
    let mut wctype: [WCHAR; LOCALE_NAME_MAX_LENGTH as usize] = [0; LOCALE_NAME_MAX_LENGTH as usize];

    memset(
        wctype.as_mut_ptr() as *mut c_void,
        0,
        core::mem::size_of_val(&wctype),
    );
    MultiByteToWideChar(
        CP_ACP,
        0,
        ctype,
        -1,
        wctype.as_mut_ptr(),
        LOCALE_NAME_MAX_LENGTH as c_int,
    );

    if GetLocaleInfoEx(
        wctype.as_ptr(),
        LOCALE_IDEFAULTANSICODEPAGE | LOCALE_RETURN_NUMBER,
        &raw mut cp as LPWSTR,
        (core::mem::size_of_val(&cp) / core::mem::size_of::<WCHAR>()) as c_int,
    ) > 0
    {
        r = malloc(16) as *mut c_char; /* excess */
        if !r.is_null() {
            /*
             * If the return value is CP_ACP that means no ANSI code page is
             * available, so only Unicode can be used for the locale.
             */
            if cp == CP_ACP as uint32 {
                strcpy(r, c"utf8".as_ptr());
            } else {
                sprintf!(r, "CP%u", cp);
            }
        }
    } else {
        /*
         * Locale format on Win32 is <Language>_<Country>.<CodePage>.  For
         * example, English_United States.1252.  If we see digits after the
         * last dot, assume it's a codepage number.  Otherwise, we might be
         * dealing with a Unix-style locale string; Windows' setlocale() will
         * take those even though GetLocaleInfoEx() won't, so we end up here.
         * In that case, just return what's after the last dot and hope we can
         * find it in our table.
         */
        codepage = strrchr(ctype, b'.' as c_int);
        if !codepage.is_null() {
            let ln: usize;

            codepage = codepage.add(1);
            ln = strlen(codepage);
            r = malloc(ln.wrapping_add(3)) as *mut c_char;
            if !r.is_null() {
                if strspn(codepage, c"0123456789".as_ptr()) == ln {
                    sprintf!(r, "CP%s", codepage);
                } else {
                    strcpy(r, codepage);
                }
            }
        }
    }

    r
}

/* #ifndef FRONTEND */
/*
 * Given a Windows code page identifier, find the corresponding PostgreSQL
 * encoding.  Issue a warning and return -1 if none found.
 */
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_codepage_to_encoding(cp: UINT) -> c_int {
    pg_func!(pg_codepage_to_encoding);
    let mut sys: [c_char; 16] = [0; 16]; /* uninitialized in the C */
    let mut i: c_int;

    sprintf!(sys.as_mut_ptr(), "CP%u", cp);

    /* Check the table */
    i = 0;
    while !encoding_match_list.0[i as usize].system_enc_name.is_null() {
        if pg_strcasecmp(
            sys.as_ptr(),
            encoding_match_list.0[i as usize].system_enc_name,
        ) == 0
        {
            return encoding_match_list.0[i as usize].pg_enc_code as c_int;
        }
        i += 1;
    }

    ereport!(
        WARNING,
        errmsg!(
            "could not determine encoding for codeset \"%s\"",
            sys.as_ptr()
        )
    );

    -1
}
/* #endif */
/* #endif							/ * WIN32 * / */

/*
 * Given a setting for LC_CTYPE, return the Postgres ID of the associated
 * encoding, if we can determine it.  Return -1 if we can't determine it.
 *
 * Pass in NULL to get the encoding for the current locale setting.
 * Pass "" to get the encoding selected by the server's environment.
 *
 * If the result is PG_SQL_ASCII, callers should treat it as being compatible
 * with any desired encoding.
 *
 * If running in the backend and write_message is false, this function must
 * cope with the possibility that elog() and palloc() are not yet usable.
 */
/*
 * The table's pg_enc codes are returned as the int they are in C (an enum
 * constant), and i is bounded by the table's end marker.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_encoding_from_locale(
    mut ctype: *const c_char,
    write_message: bool,
) -> c_int {
    pg_func!(pg_get_encoding_from_locale);
    let mut sys: *mut c_char;
    let mut i: c_int;

    /* #ifndef WIN32 */
    #[cfg(not(windows))]
    let loc: locale_t;
    /* #endif */

    /* Get the CODESET property, and also LC_CTYPE if not passed in */
    if ctype.is_null() {
        ctype = setlocale(LC_CTYPE, null());
    }

    /* If locale is C or POSIX, we can allow all encodings */
    if pg_strcasecmp(ctype, c"C".as_ptr()) == 0 || pg_strcasecmp(ctype, c"POSIX".as_ptr()) == 0 {
        return PG_SQL_ASCII as c_int;
    }

    /* #ifndef WIN32 */
    #[cfg(not(windows))]
    {
        loc = newlocale(LC_CTYPE_MASK, ctype, null_mut());
        if loc.is_null() {
            return -1; /* bogus ctype passed in? */
        }

        sys = nl_langinfo_l(CODESET, loc);
        if !sys.is_null() {
            sys = strdup(sys);
        }

        freelocale(loc);
    }
    /* #else */
    #[cfg(windows)]
    {
        sys = win32_get_codeset(ctype);
    }
    /* #endif */

    if sys.is_null() {
        return -1; /* out of memory; unlikely */
    }

    /* Check the table */
    i = 0;
    while !encoding_match_list.0[i as usize].system_enc_name.is_null() {
        if pg_strcasecmp(sys, encoding_match_list.0[i as usize].system_enc_name) == 0 {
            free(sys as *mut c_void);
            return encoding_match_list.0[i as usize].pg_enc_code as c_int;
        }
        i += 1;
    }

    /* Special-case kluges for particular platforms go here */

    /*
     * #ifdef __darwin__: src/include/port/darwin.h, the port header of
     * macOS only, defines it.
     */
    #[cfg(target_os = "macos")]
    {
        /*
         * Current macOS has many locales that report an empty string for CODESET,
         * but they all seem to actually use UTF-8.
         */
        if strlen(sys) == 0 {
            free(sys as *mut c_void);
            return PG_UTF8 as c_int;
        }
    }
    /* #endif */

    /*
     * We print a warning if we got a CODESET string but couldn't recognize
     * it.  This means we need another entry in the table.
     */
    if write_message {
        /* #ifdef FRONTEND */
        // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
        /* #else */
        ereport!(
            WARNING,
            errmsg!(
                "could not determine encoding for locale \"%s\": codeset is \"%s\"",
                ctype,
                sys
            )
        );
        /* #endif */
    }

    free(sys as *mut c_void);
    -1
}
