/*-------------------------------------------------------------------------
 *
 *	  Utility functions for conversion procs.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/mb/conv.rs
 *
 * Ported from conv.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_void};
use core::mem::size_of;

use pg_sys::libc::bsearch;
use pg_sys::*;

pg_check_decl!(local2local(_, _, _, _, _, _, _));
pg_check_decl!(UtfToLocal(_, _, _, _, _, _, _, _, _));
pg_check_decl!(LocalToUtf(_, _, _, _, _, _, _, _, _));

/*
 * local2local: a generic single byte charset encoding
 * conversion between two ASCII-superset encodings.
 *
 * l points to the source string of length len
 * p is the output area (must be large enough!)
 * src_encoding is the PG identifier for the source encoding
 * dest_encoding is the PG identifier for the target encoding
 * tab holds conversion entries for the source charset
 * starting from 128 (0x80). each entry in the table holds the corresponding
 * code point for the target charset, or 0 if there is no equivalent code.
 *
 * Returns the number of input bytes consumed.  If noError is true, this can
 * be less than 'len'.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn local2local(
    mut l: *const c_uchar,
    mut p: *mut c_uchar,
    mut len: c_int,
    src_encoding: c_int,
    dest_encoding: c_int,
    tab: *const c_uchar,
    noError: bool,
) -> c_int {
    let start: *const c_uchar = l;
    let mut c1: c_uchar;
    let mut c2: c_uchar;

    while len > 0 {
        c1 = *l;
        if c1 == 0 {
            if noError {
                break;
            }
            report_invalid_encoding(src_encoding, l as *const c_char, len);
        }
        if IS_HIGHBIT_SET(c1 as c_char) == 0 {
            *p = c1;
            p = p.add(1);
        } else {
            /* c1 is promoted to int; the int index is at least 0 here */
            c2 = *tab.offset((c1 as c_int - HIGHBIT) as isize);
            if c2 != 0 {
                *p = c2;
                p = p.add(1);
            } else {
                if noError {
                    break;
                }
                report_untranslatable_char(src_encoding, dest_encoding, l as *const c_char, len);
            }
        }
        l = l.add(1);
        len -= 1;
    }
    *p = b'\0';

    /* the ptrdiff_t is converted to int on return */
    l.offset_from(start) as c_int
}

/*
 * comparison routine for bsearch()
 * this routine is intended for combined UTF8 -> local code
 */
/* Called from bsearch: hence the C ABI. */
unsafe extern "C" fn compare3(p1: *const c_void, p2: *const c_void) -> c_int {
    let s1: uint32;
    let s2: uint32;
    let d1: uint32;
    let d2: uint32;

    s1 = *(p1 as *const uint32);
    s2 = *(p1 as *const uint32).add(1);
    d1 = (*(p2 as *const pg_utf_to_local_combined)).utf1;
    d2 = (*(p2 as *const pg_utf_to_local_combined)).utf2;
    if s1 > d1 || (s1 == d1 && s2 > d2) {
        1
    } else if s1 == d1 && s2 == d2 {
        0
    } else {
        -1
    }
}

/*
 * comparison routine for bsearch()
 * this routine is intended for local code -> combined UTF8
 */
/* Called from bsearch: hence the C ABI. */
unsafe extern "C" fn compare4(p1: *const c_void, p2: *const c_void) -> c_int {
    let v1: uint32;
    let v2: uint32;

    v1 = *(p1 as *const uint32);
    v2 = (*(p2 as *const pg_local_to_utf_combined)).code;
    if v1 > v2 {
        1
    } else if v1 == v2 {
        0
    } else {
        -1
    }
}

/*
 * store 32bit character representation into multibyte stream
 */
#[inline(always)]
unsafe fn store_coded_char(mut dest: *mut c_uchar, code: uint32) -> *mut c_uchar {
    /* each uint32 value is converted to unsigned char by the assignment */
    if code & 0xff000000 != 0 {
        *dest = (code >> 24) as c_uchar;
        dest = dest.add(1);
    }
    if code & 0x00ff0000 != 0 {
        *dest = (code >> 16) as c_uchar;
        dest = dest.add(1);
    }
    if code & 0x0000ff00 != 0 {
        *dest = (code >> 8) as c_uchar;
        dest = dest.add(1);
    }
    if code & 0x000000ff != 0 {
        *dest = code as c_uchar;
        dest = dest.add(1);
    }
    dest
}

/*
 * Convert a character using a conversion radix tree.
 *
 * 'l' is the length of the input character in bytes, and b1-b4 are
 * the input character's bytes.
 *
 * The index expressions: with chars32, idx is uint32 and the byte and the
 * lower bound are promoted to int, so the subscript is computed in uint32.
 * With chars16, idx is uint16 and everything is promoted to int, so the
 * subscript is an int.  The 1-byte case uses the uint32 b1root directly, so
 * its subscript is a uint32 for both tables.
 */
#[inline(always)]
unsafe fn pg_mb_radix_conv(
    rt: *const pg_mb_radix_tree,
    l: c_int,
    b1: c_uchar,
    b2: c_uchar,
    b3: c_uchar,
    b4: c_uchar,
) -> uint32 {
    if l == 4 {
        /* 4-byte code */

        /* check code validity */
        if b1 < (*rt).b4_1_lower
            || b1 > (*rt).b4_1_upper
            || b2 < (*rt).b4_2_lower
            || b2 > (*rt).b4_2_upper
            || b3 < (*rt).b4_3_lower
            || b3 > (*rt).b4_3_upper
            || b4 < (*rt).b4_4_lower
            || b4 > (*rt).b4_4_upper
        {
            return 0;
        }

        /* perform lookup */
        if !(*rt).chars32.is_null() {
            let mut idx: uint32 = (*rt).b4root;

            idx = *(*rt).chars32.add(sub32(b1, idx, (*rt).b4_1_lower));
            idx = *(*rt).chars32.add(sub32(b2, idx, (*rt).b4_2_lower));
            idx = *(*rt).chars32.add(sub32(b3, idx, (*rt).b4_3_lower));
            *(*rt).chars32.add(sub32(b4, idx, (*rt).b4_4_lower))
        } else {
            let mut idx: uint16 = (*rt).b4root as uint16;

            idx = *(*rt).chars16.offset(sub16(b1, idx, (*rt).b4_1_lower));
            idx = *(*rt).chars16.offset(sub16(b2, idx, (*rt).b4_2_lower));
            idx = *(*rt).chars16.offset(sub16(b3, idx, (*rt).b4_3_lower));
            *(*rt).chars16.offset(sub16(b4, idx, (*rt).b4_4_lower)) as uint32
        }
    } else if l == 3 {
        /* 3-byte code */

        /* check code validity */
        if b2 < (*rt).b3_1_lower
            || b2 > (*rt).b3_1_upper
            || b3 < (*rt).b3_2_lower
            || b3 > (*rt).b3_2_upper
            || b4 < (*rt).b3_3_lower
            || b4 > (*rt).b3_3_upper
        {
            return 0;
        }

        /* perform lookup */
        if !(*rt).chars32.is_null() {
            let mut idx: uint32 = (*rt).b3root;

            idx = *(*rt).chars32.add(sub32(b2, idx, (*rt).b3_1_lower));
            idx = *(*rt).chars32.add(sub32(b3, idx, (*rt).b3_2_lower));
            *(*rt).chars32.add(sub32(b4, idx, (*rt).b3_3_lower))
        } else {
            let mut idx: uint16 = (*rt).b3root as uint16;

            idx = *(*rt).chars16.offset(sub16(b2, idx, (*rt).b3_1_lower));
            idx = *(*rt).chars16.offset(sub16(b3, idx, (*rt).b3_2_lower));
            *(*rt).chars16.offset(sub16(b4, idx, (*rt).b3_3_lower)) as uint32
        }
    } else if l == 2 {
        /* 2-byte code */

        /* check code validity - first byte */
        if b3 < (*rt).b2_1_lower
            || b3 > (*rt).b2_1_upper
            || b4 < (*rt).b2_2_lower
            || b4 > (*rt).b2_2_upper
        {
            return 0;
        }

        /* perform lookup */
        if !(*rt).chars32.is_null() {
            let mut idx: uint32 = (*rt).b2root;

            idx = *(*rt).chars32.add(sub32(b3, idx, (*rt).b2_1_lower));
            *(*rt).chars32.add(sub32(b4, idx, (*rt).b2_2_lower))
        } else {
            let mut idx: uint16 = (*rt).b2root as uint16;

            idx = *(*rt).chars16.offset(sub16(b3, idx, (*rt).b2_1_lower));
            *(*rt).chars16.offset(sub16(b4, idx, (*rt).b2_2_lower)) as uint32
        }
    } else if l == 1 {
        /* 1-byte code */

        /* check code validity - first byte */
        if b4 < (*rt).b1_lower || b4 > (*rt).b1_upper {
            return 0;
        }

        /* perform lookup */
        if !(*rt).chars32.is_null() {
            *(*rt).chars32.add(sub32(b4, (*rt).b1root, (*rt).b1_lower))
        } else {
            *(*rt).chars16.add(sub32(b4, (*rt).b1root, (*rt).b1_lower)) as uint32
        }
    } else {
        0 /* shouldn't happen */
    }
}

/*
 * The subscript `b + idx - lower` with a uint32 idx: `b + idx` is int plus
 * uint32, computed in uint32, and so is the subtraction.  Unsigned C
 * arithmetic wraps; the unsigned subscript is zero-extended.
 */
#[inline(always)]
fn sub32(b: c_uchar, idx: uint32, lower: uint8) -> usize {
    (b as c_int as uint32)
        .wrapping_add(idx)
        .wrapping_sub(lower as c_int as uint32) as usize
}

/*
 * The subscript `b + idx - lower` with a uint16 idx: all three operands are
 * promoted to int, and the int subscript is sign-extended.  It cannot
 * overflow: at most 255 + 65535.
 */
#[inline(always)]
fn sub16(b: c_uchar, idx: uint16, lower: uint8) -> isize {
    (b as c_int + idx as c_int - lower as c_int) as isize
}

/*
 * UTF8 ---> local code
 *
 * utf: input string in UTF8 encoding (need not be null-terminated)
 * len: length of input string (in bytes)
 * iso: pointer to the output area (must be large enough!)
 *		  (output string will be null-terminated)
 * map: conversion map for single characters
 * cmap: conversion map for combined characters
 *		  (optional, pass NULL if none)
 * cmapsize: number of entries in the conversion map for combined characters
 *		  (optional, pass 0 if none)
 * conv_func: algorithmic encoding conversion function
 *		  (optional, pass NULL if none)
 * encoding: PG identifier for the local encoding
 *
 * For each character, the cmap (if provided) is consulted first; if no match,
 * the map is consulted next; if still no match, the conv_func (if provided)
 * is applied.  An error is raised if no match is found.
 *
 * See pg_wchar.h for more details about the data structures used here.
 *
 * Returns the number of input bytes consumed.  If noError is true, this can
 * be less than 'len'.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UtfToLocal(
    mut utf: *const c_uchar,
    mut len: c_int,
    mut iso: *mut c_uchar,
    map: *const pg_mb_radix_tree,
    cmap: *const pg_utf_to_local_combined,
    cmapsize: c_int,
    conv_func: utf_local_conversion_func,
    encoding: c_int,
    noError: bool,
) -> c_int {
    pg_func!(UtfToLocal);
    let mut iutf: uint32;
    let mut l: c_int;
    let mut cp: *const pg_utf_to_local_combined;
    let start: *const c_uchar = utf;

    if !PG_VALID_ENCODING(encoding) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid encoding number: %d", encoding)
        );
    }

    /* for (; len > 0; len -= l): the step is repeated before every continue */
    while len > 0 {
        let mut b1: c_uchar = 0;
        let mut b2: c_uchar = 0;
        /*
         * the C's initializers; never read: every length 2 to 4 sets b3 and
         * b4, and the elog(ERROR) of any other length does not return
         */
        #[allow(unused_assignments)]
        let mut b3: c_uchar = 0;
        #[allow(unused_assignments)]
        let mut b4: c_uchar = 0;

        /* "break" cases all represent errors */
        if *utf == b'\0' {
            break;
        }

        l = pg_utf_mblen(utf);
        if len < l {
            break;
        }

        if !pg_utf8_islegal(utf, l) {
            break;
        }

        if l == 1 {
            /* ASCII case is easy, assume it's one-to-one conversion */
            *iso = *utf;
            iso = iso.add(1);
            utf = utf.add(1);
            len = len.wrapping_sub(l);
            continue;
        }

        /* collect coded char of length l */
        if l == 2 {
            b3 = *utf;
            utf = utf.add(1);
            b4 = *utf;
            utf = utf.add(1);
        } else if l == 3 {
            b2 = *utf;
            utf = utf.add(1);
            b3 = *utf;
            utf = utf.add(1);
            b4 = *utf;
            utf = utf.add(1);
        } else if l == 4 {
            b1 = *utf;
            utf = utf.add(1);
            b2 = *utf;
            utf = utf.add(1);
            b3 = *utf;
            utf = utf.add(1);
            b4 = *utf;
            utf = utf.add(1);
        } else {
            elog!(ERROR, "unsupported character length %d", l);
            /* iutf = 0; -- keep compiler quiet: elog(ERROR) does not return */
        }
        /* the bytes are promoted to int; the int result is converted to uint32 */
        iutf = ((b1 as c_int) << 24 | (b2 as c_int) << 16 | (b3 as c_int) << 8 | b4 as c_int)
            as uint32;

        /* First, try with combined map if possible */
        if !cmap.is_null() && len > l {
            let utf_save: *const c_uchar = utf;
            let len_save: c_int = len;
            let l_save: c_int = l;

            /* collect next character, same as above */
            len = len.wrapping_sub(l);

            l = pg_utf_mblen(utf);
            if len < l {
                /* need more data to decide if this is a combined char */
                utf = utf.offset(-(l_save as isize));
                break;
            }

            if !pg_utf8_islegal(utf, l) {
                if !noError {
                    report_invalid_encoding(PG_UTF8 as c_int, utf as *const c_char, len);
                }
                utf = utf.offset(-(l_save as isize));
                break;
            }

            /* We assume ASCII character cannot be in combined map */
            if l > 1 {
                let mut iutf2: uint32;
                let mut cutf: [uint32; 2] = [0; 2];

                /*
                 * Each byte is promoted to int and shifted in int; the int is
                 * converted to uint32 by the assignment or the |=.
                 */
                if l == 2 {
                    iutf2 = ((*utf as c_int) << 8) as uint32;
                    utf = utf.add(1);
                    iutf2 |= *utf as c_int as uint32;
                    utf = utf.add(1);
                } else if l == 3 {
                    iutf2 = ((*utf as c_int) << 16) as uint32;
                    utf = utf.add(1);
                    iutf2 |= ((*utf as c_int) << 8) as uint32;
                    utf = utf.add(1);
                    iutf2 |= *utf as c_int as uint32;
                    utf = utf.add(1);
                } else if l == 4 {
                    iutf2 = ((*utf as c_int) << 24) as uint32;
                    utf = utf.add(1);
                    iutf2 |= ((*utf as c_int) << 16) as uint32;
                    utf = utf.add(1);
                    iutf2 |= ((*utf as c_int) << 8) as uint32;
                    utf = utf.add(1);
                    iutf2 |= *utf as c_int as uint32;
                    utf = utf.add(1);
                } else {
                    elog!(ERROR, "unsupported character length %d", l);
                    /* iutf2 = 0; -- keep compiler quiet: elog(ERROR) does not return */
                }

                cutf[0] = iutf;
                cutf[1] = iutf2;

                /* cmapsize is converted to size_t */
                cp = bsearch(
                    (&raw const cutf).cast(),
                    cmap as *const c_void,
                    cmapsize as usize,
                    size_of::<pg_utf_to_local_combined>(),
                    Some(compare3),
                ) as *const pg_utf_to_local_combined;

                if !cp.is_null() {
                    iso = store_coded_char(iso, (*cp).code);
                    len = len.wrapping_sub(l);
                    continue;
                }
            }

            /* fail, so back up to reprocess second character next time */
            utf = utf_save;
            len = len_save;
            l = l_save;
        }

        /* Now check ordinary map */
        if !map.is_null() {
            let converted: uint32 = pg_mb_radix_conv(map, l, b1, b2, b3, b4);

            if converted != 0 {
                iso = store_coded_char(iso, converted);
                len = len.wrapping_sub(l);
                continue;
            }
        }

        /* if there's a conversion function, try that */
        if conv_func.is_some() {
            let converted: uint32 = conv_func.unwrap_unchecked()(iutf);

            if converted != 0 {
                iso = store_coded_char(iso, converted);
                len = len.wrapping_sub(l);
                continue;
            }
        }

        /* failed to translate this character */
        utf = utf.offset(-(l as isize));
        if noError {
            break;
        }
        report_untranslatable_char(PG_UTF8 as c_int, encoding, utf as *const c_char, len);
        len = len.wrapping_sub(l);
    }

    /* if we broke out of loop early, must be invalid input */
    if len > 0 && !noError {
        report_invalid_encoding(PG_UTF8 as c_int, utf as *const c_char, len);
    }

    *iso = b'\0';

    /* the ptrdiff_t is converted to int on return */
    utf.offset_from(start) as c_int
}

/*
 * local code ---> UTF8
 *
 * iso: input string in local encoding (need not be null-terminated)
 * len: length of input string (in bytes)
 * utf: pointer to the output area (must be large enough!)
 *		  (output string will be null-terminated)
 * map: conversion map for single characters
 * cmap: conversion map for combined characters
 *		  (optional, pass NULL if none)
 * cmapsize: number of entries in the conversion map for combined characters
 *		  (optional, pass 0 if none)
 * conv_func: algorithmic encoding conversion function
 *		  (optional, pass NULL if none)
 * encoding: PG identifier for the local encoding
 *
 * For each character, the map is consulted first; if no match, the cmap
 * (if provided) is consulted next; if still no match, the conv_func
 * (if provided) is applied.  An error is raised if no match is found.
 *
 * See pg_wchar.h for more details about the data structures used here.
 *
 * Returns the number of input bytes consumed.  If noError is true, this can
 * be less than 'len'.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LocalToUtf(
    mut iso: *const c_uchar,
    mut len: c_int,
    mut utf: *mut c_uchar,
    map: *const pg_mb_radix_tree,
    cmap: *const pg_local_to_utf_combined,
    cmapsize: c_int,
    conv_func: utf_local_conversion_func,
    encoding: c_int,
    noError: bool,
) -> c_int {
    pg_func!(LocalToUtf);
    let mut iiso: uint32;
    let mut l: c_int;
    let mut cp: *const pg_local_to_utf_combined;
    let start: *const c_uchar = iso;

    if !PG_VALID_ENCODING(encoding) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid encoding number: %d", encoding)
        );
    }

    /* for (; len > 0; len -= l): the step is repeated before every continue */
    while len > 0 {
        let mut b1: c_uchar = 0;
        let mut b2: c_uchar = 0;
        let mut b3: c_uchar = 0;
        /*
         * the C's initializer; never read: every length 1 to 4 sets b4, and
         * the elog(ERROR) of any other length does not return
         */
        #[allow(unused_assignments)]
        let mut b4: c_uchar = 0;

        /* "break" cases all represent errors */
        if *iso == b'\0' {
            break;
        }

        if IS_HIGHBIT_SET(*iso as c_char) == 0 {
            /* ASCII case is easy, assume it's one-to-one conversion */
            *utf = *iso;
            utf = utf.add(1);
            iso = iso.add(1);
            l = 1;
            len = len.wrapping_sub(l);
            continue;
        }

        l = pg_encoding_verifymbchar(encoding, iso as *const c_char, len);
        if l < 0 {
            break;
        }

        /* collect coded char of length l */
        if l == 1 {
            b4 = *iso;
            iso = iso.add(1);
        } else if l == 2 {
            b3 = *iso;
            iso = iso.add(1);
            b4 = *iso;
            iso = iso.add(1);
        } else if l == 3 {
            b2 = *iso;
            iso = iso.add(1);
            b3 = *iso;
            iso = iso.add(1);
            b4 = *iso;
            iso = iso.add(1);
        } else if l == 4 {
            b1 = *iso;
            iso = iso.add(1);
            b2 = *iso;
            iso = iso.add(1);
            b3 = *iso;
            iso = iso.add(1);
            b4 = *iso;
            iso = iso.add(1);
        } else {
            elog!(ERROR, "unsupported character length %d", l);
            /* iiso = 0; -- keep compiler quiet: elog(ERROR) does not return */
        }
        /* the bytes are promoted to int; the int result is converted to uint32 */
        iiso = ((b1 as c_int) << 24 | (b2 as c_int) << 16 | (b3 as c_int) << 8 | b4 as c_int)
            as uint32;

        if !map.is_null() {
            let converted: uint32 = pg_mb_radix_conv(map, l, b1, b2, b3, b4);

            if converted != 0 {
                utf = store_coded_char(utf, converted);
                len = len.wrapping_sub(l);
                continue;
            }

            /* If there's a combined character map, try that */
            if !cmap.is_null() {
                /* cmapsize is converted to size_t */
                cp = bsearch(
                    (&raw const iiso).cast(),
                    cmap as *const c_void,
                    cmapsize as usize,
                    size_of::<pg_local_to_utf_combined>(),
                    Some(compare4),
                ) as *const pg_local_to_utf_combined;

                if !cp.is_null() {
                    utf = store_coded_char(utf, (*cp).utf1);
                    utf = store_coded_char(utf, (*cp).utf2);
                    len = len.wrapping_sub(l);
                    continue;
                }
            }
        }

        /* if there's a conversion function, try that */
        if conv_func.is_some() {
            let converted: uint32 = conv_func.unwrap_unchecked()(iiso);

            if converted != 0 {
                utf = store_coded_char(utf, converted);
                len = len.wrapping_sub(l);
                continue;
            }
        }

        /* failed to translate this character */
        iso = iso.offset(-(l as isize));
        if noError {
            break;
        }
        report_untranslatable_char(encoding, PG_UTF8 as c_int, iso as *const c_char, len);
        len = len.wrapping_sub(l);
    }

    /* if we broke out of loop early, must be invalid input */
    if len > 0 && !noError {
        report_invalid_encoding(encoding, iso as *const c_char, len);
    }

    *utf = b'\0';

    /* the ptrdiff_t is converted to int on return */
    iso.offset_from(start) as c_int
}
