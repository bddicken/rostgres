/*-------------------------------------------------------------------------
 *
 * regc_pg_locale.rs
 *	  ctype functions adapted to work on pg_wchar (a/k/a chr),
 *	  and functions to cache the results of wholesale ctype probing.
 *
 * This file is #included by regcomp.c; it's not meant to compile standalone.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/regex/regc_pg_locale.rs
 *
 * Ported from regc_pg_locale.c.
 *
 * Port notes.
 *
 * regc_pg_locale.c is #included by regcomp.c; see the notes at the top of
 * regcomp.rs for how the unit is laid out.  pg_set_regex_collation() is
 * exported (regex/regex.h); every other function is static in C and a
 * pub(crate) unsafe fn here.  The C includes catalog/pg_collation.h,
 * common/unicode_case.h, common/unicode_category.h, utils/pg_locale.h and
 * utils/pg_locale_c.h: all in pg_sys.
 *
 * A regc_wc_probefunc is a Rust-ABI function pointer, as the probe
 * functions are Rust-ABI statics; regc_ctype_get_cache() compares two of
 * them by address, as the C does, with core::ptr::fn_addr_eq.  Every
 * address that reaches it is taken in one function, cclasscvec(), so the
 * same function always gives the same address.
 *
 * The C's `#if MAX_SIMPLE_CHR >= 127` and `#if MAX_SIMPLE_CHR >= UCHAR_MAX`
 * test regcustom.h constants, not pg_config.h symbols: they are plain ifs
 * on the constants here, and both branches are compiled.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::size_of;
use core::ptr::{fn_addr_eq, null_mut};

use pg_sys::libc::UCHAR_MAX;
use pg_sys::*;

pg_check_decl!(pg_set_regex_collation(_));

static mut pg_regex_locale: pg_locale_t = null_mut();

/*
 * pg_set_regex_collation: set collation for these functions to obey
 *
 * This is called when beginning compilation or execution of a regexp.
 * Since there's no need for reentrancy of regexp operations, it's okay
 * to store the results in static variables.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_set_regex_collation(collation: Oid) {
    pg_func!(pg_set_regex_collation);
    #[allow(unused_assignments)] /* the C's initializer, never read */ let mut locale: pg_locale_t =
        null_mut();

    if !OidIsValid(collation) {
        /*
         * This typically means that the parser could not resolve a conflict
         * of implicit collations, so report it that way.
         */
        ereport!(
            ERROR,
            errcode(ERRCODE_INDETERMINATE_COLLATION),
            errmsg!("could not determine which collation to use for regular expression"),
            errhint!("Use the COLLATE clause to set the collation explicitly.")
        );
    }

    locale = pg_newlocale_from_collation(collation);

    if !(*locale).deterministic {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("nondeterministic collations are not supported for regular expressions")
        );
    }

    pg_regex_locale = locale;
}

/*
 * The following functions overlap with those defined in pg_locale.c. XXX:
 * consider refactor.
 */

pub(crate) unsafe fn regc_wc_isdigit(c: pg_wchar) -> c_int {
    if (*pg_regex_locale).ctype_is_c {
        (c <= 127 as pg_wchar && (pg_char_properties[c as usize] as c_int & PG_ISDIGIT) != 0)
            as c_int
    } else {
        (*(*pg_regex_locale).ctype).wc_isdigit.unwrap_unchecked()(c, pg_regex_locale) as c_int
    }
}

pub(crate) unsafe fn regc_wc_isalpha(c: pg_wchar) -> c_int {
    if (*pg_regex_locale).ctype_is_c {
        (c <= 127 as pg_wchar && (pg_char_properties[c as usize] as c_int & PG_ISALPHA) != 0)
            as c_int
    } else {
        (*(*pg_regex_locale).ctype).wc_isalpha.unwrap_unchecked()(c, pg_regex_locale) as c_int
    }
}

pub(crate) unsafe fn regc_wc_isalnum(c: pg_wchar) -> c_int {
    if (*pg_regex_locale).ctype_is_c {
        (c <= 127 as pg_wchar && (pg_char_properties[c as usize] as c_int & PG_ISALNUM) != 0)
            as c_int
    } else {
        (*(*pg_regex_locale).ctype).wc_isalnum.unwrap_unchecked()(c, pg_regex_locale) as c_int
    }
}

pub(crate) unsafe fn regc_wc_isword(c: pg_wchar) -> c_int {
    /* We define word characters as alnum class plus underscore */
    if c == CHR(b'_' as c_int) as pg_wchar {
        return 1;
    }
    regc_wc_isalnum(c)
}

pub(crate) unsafe fn regc_wc_isupper(c: pg_wchar) -> c_int {
    if (*pg_regex_locale).ctype_is_c {
        (c <= 127 as pg_wchar && (pg_char_properties[c as usize] as c_int & PG_ISUPPER) != 0)
            as c_int
    } else {
        (*(*pg_regex_locale).ctype).wc_isupper.unwrap_unchecked()(c, pg_regex_locale) as c_int
    }
}

pub(crate) unsafe fn regc_wc_islower(c: pg_wchar) -> c_int {
    if (*pg_regex_locale).ctype_is_c {
        (c <= 127 as pg_wchar && (pg_char_properties[c as usize] as c_int & PG_ISLOWER) != 0)
            as c_int
    } else {
        (*(*pg_regex_locale).ctype).wc_islower.unwrap_unchecked()(c, pg_regex_locale) as c_int
    }
}

pub(crate) unsafe fn regc_wc_isgraph(c: pg_wchar) -> c_int {
    if (*pg_regex_locale).ctype_is_c {
        (c <= 127 as pg_wchar && (pg_char_properties[c as usize] as c_int & PG_ISGRAPH) != 0)
            as c_int
    } else {
        (*(*pg_regex_locale).ctype).wc_isgraph.unwrap_unchecked()(c, pg_regex_locale) as c_int
    }
}

pub(crate) unsafe fn regc_wc_isprint(c: pg_wchar) -> c_int {
    if (*pg_regex_locale).ctype_is_c {
        (c <= 127 as pg_wchar && (pg_char_properties[c as usize] as c_int & PG_ISPRINT) != 0)
            as c_int
    } else {
        (*(*pg_regex_locale).ctype).wc_isprint.unwrap_unchecked()(c, pg_regex_locale) as c_int
    }
}

pub(crate) unsafe fn regc_wc_ispunct(c: pg_wchar) -> c_int {
    if (*pg_regex_locale).ctype_is_c {
        (c <= 127 as pg_wchar && (pg_char_properties[c as usize] as c_int & PG_ISPUNCT) != 0)
            as c_int
    } else {
        (*(*pg_regex_locale).ctype).wc_ispunct.unwrap_unchecked()(c, pg_regex_locale) as c_int
    }
}

pub(crate) unsafe fn regc_wc_isspace(c: pg_wchar) -> c_int {
    if (*pg_regex_locale).ctype_is_c {
        (c <= 127 as pg_wchar && (pg_char_properties[c as usize] as c_int & PG_ISSPACE) != 0)
            as c_int
    } else {
        (*(*pg_regex_locale).ctype).wc_isspace.unwrap_unchecked()(c, pg_regex_locale) as c_int
    }
}

pub(crate) unsafe fn regc_wc_toupper(c: pg_wchar) -> pg_wchar {
    if (*pg_regex_locale).ctype_is_c {
        if c <= 127 as pg_wchar {
            return pg_ascii_toupper(c as c_uchar) as pg_wchar;
        }
        c
    } else {
        (*(*pg_regex_locale).ctype).wc_toupper.unwrap_unchecked()(c, pg_regex_locale)
    }
}

pub(crate) unsafe fn regc_wc_tolower(c: pg_wchar) -> pg_wchar {
    if (*pg_regex_locale).ctype_is_c {
        if c <= 127 as pg_wchar {
            return pg_ascii_tolower(c as c_uchar) as pg_wchar;
        }
        c
    } else {
        (*(*pg_regex_locale).ctype).wc_tolower.unwrap_unchecked()(c, pg_regex_locale)
    }
}

/*
 * These functions cache the results of probing libc's ctype behavior for
 * all character codes of interest in a given encoding/collation.  The
 * result is provided as a "struct cvec", but notice that the representation
 * is a touch different from a cvec created by regc_cvec.c: we allocate the
 * chrs[] and ranges[] arrays separately from the struct so that we can
 * realloc them larger at need.  This is okay since the cvecs made here
 * should never be freed by freecvec().
 *
 * We use malloc not palloc since we mustn't lose control on out-of-memory;
 * the main regex code expects us to return a failure indication instead.
 */

pub(crate) type regc_wc_probefunc = unsafe fn(c: pg_wchar) -> c_int;

#[repr(C)]
struct pg_ctype_cache {
    probefunc: regc_wc_probefunc, /* regc_wc_isalpha or a sibling */
    locale: pg_locale_t,          /* locale this entry is for */
    cv: cvec,                     /* cache entry contents */
    next: *mut pg_ctype_cache,    /* chain link */
}

static mut pg_ctype_cache_list: *mut pg_ctype_cache = null_mut();

/*
 * Add a chr or range to pcc->cv; return false if run out of memory
 */
unsafe fn store_match(pcc: *mut pg_ctype_cache, chr1: pg_wchar, nchrs: c_int) -> bool {
    let newchrs: *mut chr;

    if nchrs > 1 {
        if (*pcc).cv.nranges >= (*pcc).cv.rangespace {
            (*pcc).cv.rangespace *= 2;
            newchrs = realloc(
                (*pcc).cv.ranges as *mut c_void,
                ((*pcc).cv.rangespace as usize * size_of::<chr>() * 2) as _,
            ) as *mut chr;
            if newchrs.is_null() {
                return false;
            }
            (*pcc).cv.ranges = newchrs;
        }
        *(*pcc).cv.ranges.offset(((*pcc).cv.nranges * 2) as isize) = chr1;
        *(*pcc)
            .cv
            .ranges
            .offset(((*pcc).cv.nranges * 2 + 1) as isize) =
            chr1.wrapping_add(nchrs as pg_wchar).wrapping_sub(1);
        (*pcc).cv.nranges += 1;
    } else {
        Assert!(nchrs == 1);
        if (*pcc).cv.nchrs >= (*pcc).cv.chrspace {
            (*pcc).cv.chrspace *= 2;
            newchrs = realloc(
                (*pcc).cv.chrs as *mut c_void,
                ((*pcc).cv.chrspace as usize * size_of::<chr>()) as _,
            ) as *mut chr;
            if newchrs.is_null() {
                return false;
            }
            (*pcc).cv.chrs = newchrs;
        }
        *(*pcc).cv.chrs.offset((*pcc).cv.nchrs as isize) = chr1;
        (*pcc).cv.nchrs += 1;
    }
    true
}

/*
 * Given a probe function (e.g., regc_wc_isalpha) get a struct cvec for all
 * chrs satisfying the probe function.  The active collation is the one
 * previously set by pg_set_regex_collation.  Return NULL if out of memory.
 *
 * Note that the result must not be freed or modified by caller.
 */
pub(crate) unsafe fn regc_ctype_get_cache(
    probefunc: regc_wc_probefunc,
    cclasscode: c_int,
) -> *mut cvec {
    let mut pcc: *mut pg_ctype_cache;
    let max_chr: pg_wchar;
    let mut cur_chr: pg_wchar;
    let mut nmatches: c_int;
    let mut newchrs: *mut chr;

    /*
     * Do we already have the answer cached?
     */
    pcc = pg_ctype_cache_list;
    while !pcc.is_null() {
        if fn_addr_eq((*pcc).probefunc, probefunc) && (*pcc).locale == pg_regex_locale {
            return &raw mut (*pcc).cv;
        }
        pcc = (*pcc).next;
    }

    /* the C's `goto out_of_memory`: a break out of this block */
    'out_of_memory: {
        /*
         * Nope, so initialize some workspace ...
         */
        pcc = malloc(size_of::<pg_ctype_cache>() as _) as *mut pg_ctype_cache;
        if pcc.is_null() {
            return null_mut();
        }
        (*pcc).probefunc = probefunc;
        (*pcc).locale = pg_regex_locale;
        (*pcc).cv.nchrs = 0;
        (*pcc).cv.chrspace = 128;
        (*pcc).cv.chrs = malloc(((*pcc).cv.chrspace as usize * size_of::<chr>()) as _) as *mut chr;
        (*pcc).cv.nranges = 0;
        (*pcc).cv.rangespace = 64;
        (*pcc).cv.ranges =
            malloc(((*pcc).cv.rangespace as usize * size_of::<chr>() * 2) as _) as *mut chr;
        if (*pcc).cv.chrs.is_null() || (*pcc).cv.ranges.is_null() {
            break 'out_of_memory;
        }
        (*pcc).cv.cclasscode = cclasscode;

        /*
         * Decide how many character codes we ought to look through.  In general
         * we don't go past MAX_SIMPLE_CHR; chr codes above that are handled at
         * runtime using the "high colormap" mechanism.  However, in C locale
         * there's no need to go further than 127, and if we only have a 1-byte
         * <ctype.h> API there's no need to go further than that can handle.
         *
         * If it's not MAX_SIMPLE_CHR that's constraining the search, mark the
         * output cvec as not having any locale-dependent behavior, since there
         * will be no need to do any run-time locale checks.  (The #if's here
         * would always be true for production values of MAX_SIMPLE_CHR, but it's
         * useful to allow it to be small for testing purposes.)
         */
        if (*pg_regex_locale).ctype_is_c {
            /* #if MAX_SIMPLE_CHR >= 127 */
            if MAX_SIMPLE_CHR >= 127 {
                max_chr = 127 as pg_wchar;
                (*pcc).cv.cclasscode = -1;
            } else {
                max_chr = MAX_SIMPLE_CHR as pg_wchar;
            }
        } else if GetDatabaseEncoding() == PG_UTF8 as c_int {
            max_chr = MAX_SIMPLE_CHR as pg_wchar;
        } else {
            /* #if MAX_SIMPLE_CHR >= UCHAR_MAX */
            if MAX_SIMPLE_CHR >= UCHAR_MAX {
                max_chr = UCHAR_MAX as pg_wchar;
                (*pcc).cv.cclasscode = -1;
            } else {
                max_chr = MAX_SIMPLE_CHR as pg_wchar;
            }
        }

        /*
         * And scan 'em ...
         */
        nmatches = 0; /* number of consecutive matches */

        cur_chr = 0;
        while cur_chr <= max_chr {
            if probefunc(cur_chr) != 0 {
                nmatches += 1;
            } else if nmatches > 0 {
                if !store_match(pcc, cur_chr - nmatches as pg_wchar, nmatches) {
                    break 'out_of_memory;
                }
                nmatches = 0;
            }
            cur_chr += 1;
        }

        if nmatches > 0 && !store_match(pcc, cur_chr - nmatches as pg_wchar, nmatches) {
            break 'out_of_memory;
        }

        /*
         * We might have allocated more memory than needed, if so free it
         */
        if (*pcc).cv.nchrs == 0 {
            free((*pcc).cv.chrs as *mut c_void);
            (*pcc).cv.chrs = null_mut();
            (*pcc).cv.chrspace = 0;
        } else if (*pcc).cv.nchrs < (*pcc).cv.chrspace {
            newchrs = realloc(
                (*pcc).cv.chrs as *mut c_void,
                ((*pcc).cv.nchrs as usize * size_of::<chr>()) as _,
            ) as *mut chr;
            if newchrs.is_null() {
                break 'out_of_memory;
            }
            (*pcc).cv.chrs = newchrs;
            (*pcc).cv.chrspace = (*pcc).cv.nchrs;
        }
        if (*pcc).cv.nranges == 0 {
            free((*pcc).cv.ranges as *mut c_void);
            (*pcc).cv.ranges = null_mut();
            (*pcc).cv.rangespace = 0;
        } else if (*pcc).cv.nranges < (*pcc).cv.rangespace {
            newchrs = realloc(
                (*pcc).cv.ranges as *mut c_void,
                ((*pcc).cv.nranges as usize * size_of::<chr>() * 2) as _,
            ) as *mut chr;
            if newchrs.is_null() {
                break 'out_of_memory;
            }
            (*pcc).cv.ranges = newchrs;
            (*pcc).cv.rangespace = (*pcc).cv.nranges;
        }

        /*
         * Success, link it into cache chain
         */
        (*pcc).next = pg_ctype_cache_list;
        pg_ctype_cache_list = pcc;

        return &raw mut (*pcc).cv;
    }

    /*
     * Failure, clean up
     */
    /* out_of_memory: */
    free((*pcc).cv.chrs as *mut c_void);
    free((*pcc).cv.ranges as *mut c_void);
    free(pcc as *mut c_void);

    null_mut()
}
