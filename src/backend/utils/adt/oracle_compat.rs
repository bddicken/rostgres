/*-------------------------------------------------------------------------
 * oracle_compat.rs
 *	Oracle compatible functions.
 *
 * Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *	Author: Edmund Mergl <E.Mergl@bawue.de>
 *	Multibyte enhancement: Tatsuo Ishii <ishii@postgresql.org>
 *
 *
 * IDENTIFICATION
 *	src/backend/utils/adt/oracle_compat.rs
 *
 * Ported from oracle_compat.c.
 *
 * Port notes.
 *
 * The C's forward declarations of dotrim() and dobyteatrim() have no
 * counterpart.  dobyteatrim() is defined without "static", but the earlier
 * static declaration gives it internal linkage, so it is a private function
 * here.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_void};
use core::mem::size_of;

use pg_sys::libc::{memcmp, memcpy, strnlen};
use pg_sys::*;

pg_check_decl!(lower(_));
pg_check_decl!(upper(_));
pg_check_decl!(initcap(_));
pg_check_decl!(casefold(_));
pg_check_decl!(lpad(_));
pg_check_decl!(rpad(_));
pg_check_decl!(btrim(_));
pg_check_decl!(btrim1(_));
pg_check_decl!(byteatrim(_));
pg_check_decl!(bytealtrim(_));
pg_check_decl!(byteartrim(_));
pg_check_decl!(ltrim(_));
pg_check_decl!(ltrim1(_));
pg_check_decl!(rtrim(_));
pg_check_decl!(rtrim1(_));
pg_check_decl!(translate(_));
pg_check_decl!(ascii(_));
pg_check_decl!(chr(_));
pg_check_decl!(repeat(_));

/********************************************************************
 *
 * lower
 *
 * Syntax:
 *
 *	 text lower(text string)
 *
 * Purpose:
 *
 *	 Returns string, with all letters forced to lowercase.
 *
 ********************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lower(fcinfo: FunctionCallInfo) -> Datum {
    let in_string: *mut text = crate::varlena::PG_GETARG_TEXT_PP_fast(fcinfo, 0);
    let out_string: *mut c_char;
    let result: *mut text;

    /*
     * PERF: 19.0 always goes through str_tolower() and cstring_to_text().  For
     * a valid collation whose ctype is C, str_tolower() returns asc_tolower() of
     * the input: the strnlen(data, len) bytes before any NUL, each mapped by
     * pg_ascii_tolower(), in a palloc'd C string, which cstring_to_text() then
     * copies (strlen gives the same length) into a new text and the C string
     * is freed.  Here that text is built directly.  The locale is looked
     * up as str_tolower() would (pg_newlocale_from_collation(), through the
     * cache in varlena.rs); for an invalid collation, or any other ctype,
     * str_tolower() is called as before.
     */
    let collid: Oid = PG_GET_COLLATION(fcinfo);

    if OidIsValid(collid)
        && (*crate::varlena::pg_newlocale_from_collation_cached(collid)).ctype_is_c
    {
        let src: *const c_char = VARDATA_ANY(in_string);
        let len: usize = strnlen(src, VARSIZE_ANY_EXHDR(in_string));

        result = palloc(len + VARHDRSZ as usize) as *mut text;
        SET_VARSIZE(result, len + VARHDRSZ as usize);
        crate::formatting::ascii_tolower_copy(VARDATA(result), src, len);

        return PointerGetDatum(result);
    }

    out_string = str_tolower(
        VARDATA_ANY(in_string),
        VARSIZE_ANY_EXHDR(in_string),
        PG_GET_COLLATION(fcinfo),
    );
    result = cstring_to_text(out_string);
    pfree(out_string as *mut c_void);

    PointerGetDatum(result)
}

/********************************************************************
 *
 * upper
 *
 * Syntax:
 *
 *	 text upper(text string)
 *
 * Purpose:
 *
 *	 Returns string, with all letters forced to uppercase.
 *
 ********************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn upper(fcinfo: FunctionCallInfo) -> Datum {
    let in_string: *mut text = crate::varlena::PG_GETARG_TEXT_PP_fast(fcinfo, 0);
    let out_string: *mut c_char;
    let result: *mut text;

    /*
     * PERF: 19.0 always goes through str_toupper() and cstring_to_text().  For
     * a valid collation whose ctype is C, str_toupper() returns asc_toupper() of
     * the input: the strnlen(data, len) bytes before any NUL, each mapped by
     * pg_ascii_toupper(), in a palloc'd C string, which cstring_to_text() then
     * copies (strlen gives the same length) into a new text and the C string
     * is freed.  Here that text is built directly.  The locale is looked
     * up as str_toupper() would (pg_newlocale_from_collation(), through the
     * cache in varlena.rs); for an invalid collation, or any other ctype,
     * str_toupper() is called as before.
     */
    let collid: Oid = PG_GET_COLLATION(fcinfo);

    if OidIsValid(collid)
        && (*crate::varlena::pg_newlocale_from_collation_cached(collid)).ctype_is_c
    {
        let src: *const c_char = VARDATA_ANY(in_string);
        let len: usize = strnlen(src, VARSIZE_ANY_EXHDR(in_string));

        result = palloc(len + VARHDRSZ as usize) as *mut text;
        SET_VARSIZE(result, len + VARHDRSZ as usize);
        crate::formatting::ascii_toupper_copy(VARDATA(result), src, len);

        return PointerGetDatum(result);
    }

    out_string = str_toupper(
        VARDATA_ANY(in_string),
        VARSIZE_ANY_EXHDR(in_string),
        PG_GET_COLLATION(fcinfo),
    );
    result = cstring_to_text(out_string);
    pfree(out_string as *mut c_void);

    PointerGetDatum(result)
}

/********************************************************************
 *
 * initcap
 *
 * Syntax:
 *
 *	 text initcap(text string)
 *
 * Purpose:
 *
 *	 Returns string, with first letter of each word in uppercase, all
 *	 other letters in lowercase. A word is defined as a sequence of
 *	 alphanumeric characters, delimited by non-alphanumeric
 *	 characters.
 *
 ********************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn initcap(fcinfo: FunctionCallInfo) -> Datum {
    let in_string: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let out_string: *mut c_char;
    let result: *mut text;

    out_string = str_initcap(
        VARDATA_ANY(in_string),
        VARSIZE_ANY_EXHDR(in_string),
        PG_GET_COLLATION(fcinfo),
    );
    result = cstring_to_text(out_string);
    pfree(out_string as *mut c_void);

    PointerGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn casefold(fcinfo: FunctionCallInfo) -> Datum {
    let in_string: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let out_string: *mut c_char;
    let result: *mut text;

    out_string = str_casefold(
        VARDATA_ANY(in_string),
        VARSIZE_ANY_EXHDR(in_string),
        PG_GET_COLLATION(fcinfo),
    );
    result = cstring_to_text(out_string);
    pfree(out_string as *mut c_void);

    PointerGetDatum(result)
}

/********************************************************************
 *
 * lpad
 *
 * Syntax:
 *
 *	 text lpad(text string1, int4 len, text string2)
 *
 * Purpose:
 *
 *	 Returns string1, left-padded to length len with the sequence of
 *	 characters in string2.  If len is less than the length of string1,
 *	 instead truncate (on the right) to len.
 *
 ********************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lpad(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(lpad);
    let string1: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let mut len: int32 = PG_GETARG_INT32(fcinfo, 1);
    let string2: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let ret: *mut text;
    let mut ptr1: *mut c_char;
    let mut ptr2: *mut c_char;
    let ptr2start: *mut c_char;
    let mut ptr_ret: *mut c_char;
    let ptr2end: *const c_char;
    let mut m: c_int;
    let mut s1len: c_int;
    let mut s2len: c_int;
    /* uninitialized in the C; pg_mul_s32_overflow() sets it */
    let mut bytelen: c_int = 0;

    /* Negative len is silently taken as zero */
    if len < 0 {
        len = 0;
    }

    /* the Size is converted to int by the assignment */
    s1len = VARSIZE_ANY_EXHDR(string1) as c_int;
    if s1len < 0 {
        s1len = 0; /* shouldn't happen */
    }

    s2len = VARSIZE_ANY_EXHDR(string2) as c_int;
    if s2len < 0 {
        s2len = 0; /* shouldn't happen */
    }

    s1len = pg_mbstrlen_with_len(VARDATA_ANY(string1), s1len);

    if s1len > len {
        s1len = len; /* truncate string1 to len chars */
    }

    if s2len <= 0 {
        len = s1len; /* nothing to pad with, so don't pad */
    }

    /* compute worst-case output length */
    /* the int bytelen is converted to Size by AllocSizeIsValid()'s cast */
    if unlikely(pg_mul_s32_overflow(
        pg_database_encoding_max_length(),
        len,
        &raw mut bytelen,
    )) || unlikely(pg_add_s32_overflow(bytelen, VARHDRSZ, &raw mut bytelen))
        || unlikely(!AllocSizeIsValid(bytelen as Size))
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("requested length too large")
        );
    }

    ret = palloc(bytelen as Size) as *mut text;

    m = len.wrapping_sub(s1len);

    ptr2start = VARDATA_ANY(string2);
    ptr2 = ptr2start;
    ptr2end = ptr2.offset(s2len as isize);
    ptr_ret = VARDATA(ret);

    /* while (m--); m is not read after the loop */
    while m != 0 {
        m -= 1;
        let mlen: c_int = pg_mblen_range(ptr2, ptr2end);

        memcpy(ptr_ret as *mut c_void, ptr2 as *const c_void, mlen as usize);
        ptr_ret = ptr_ret.offset(mlen as isize);
        ptr2 = ptr2.offset(mlen as isize);
        if core::ptr::eq(ptr2, ptr2end) {
            /* wrap around at end of s2 */
            ptr2 = ptr2start;
        }
    }

    ptr1 = VARDATA_ANY(string1);

    /* while (s1len--); s1len is not read after the loop */
    while s1len != 0 {
        s1len -= 1;
        let mlen: c_int = pg_mblen_unbounded(ptr1);

        memcpy(ptr_ret as *mut c_void, ptr1 as *const c_void, mlen as usize);
        ptr_ret = ptr_ret.offset(mlen as isize);
        ptr1 = ptr1.offset(mlen as isize);
    }

    /* the ptrdiff_t is converted to the macro's uint32 */
    SET_VARSIZE(ret, ptr_ret.offset_from(ret as *mut c_char) as Size);

    PointerGetDatum(ret)
}

/********************************************************************
 *
 * rpad
 *
 * Syntax:
 *
 *	 text rpad(text string1, int4 len, text string2)
 *
 * Purpose:
 *
 *	 Returns string1, right-padded to length len with the sequence of
 *	 characters in string2.  If len is less than the length of string1,
 *	 instead truncate (on the right) to len.
 *
 ********************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rpad(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(rpad);
    let string1: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let mut len: int32 = PG_GETARG_INT32(fcinfo, 1);
    let string2: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let ret: *mut text;
    let mut ptr1: *mut c_char;
    let mut ptr2: *mut c_char;
    let ptr2start: *mut c_char;
    let mut ptr_ret: *mut c_char;
    let ptr2end: *const c_char;
    let mut m: c_int;
    let mut s1len: c_int;
    let mut s2len: c_int;
    /* uninitialized in the C; pg_mul_s32_overflow() sets it */
    let mut bytelen: c_int = 0;

    /* Negative len is silently taken as zero */
    if len < 0 {
        len = 0;
    }

    /* the Size is converted to int by the assignment */
    s1len = VARSIZE_ANY_EXHDR(string1) as c_int;
    if s1len < 0 {
        s1len = 0; /* shouldn't happen */
    }

    s2len = VARSIZE_ANY_EXHDR(string2) as c_int;
    if s2len < 0 {
        s2len = 0; /* shouldn't happen */
    }

    s1len = pg_mbstrlen_with_len(VARDATA_ANY(string1), s1len);

    if s1len > len {
        s1len = len; /* truncate string1 to len chars */
    }

    if s2len <= 0 {
        len = s1len; /* nothing to pad with, so don't pad */
    }

    /* compute worst-case output length */
    /* the int bytelen is converted to Size by AllocSizeIsValid()'s cast */
    if unlikely(pg_mul_s32_overflow(
        pg_database_encoding_max_length(),
        len,
        &raw mut bytelen,
    )) || unlikely(pg_add_s32_overflow(bytelen, VARHDRSZ, &raw mut bytelen))
        || unlikely(!AllocSizeIsValid(bytelen as Size))
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("requested length too large")
        );
    }

    ret = palloc(bytelen as Size) as *mut text;

    m = len.wrapping_sub(s1len);

    ptr1 = VARDATA_ANY(string1);

    ptr_ret = VARDATA(ret);

    /* while (s1len--); s1len is not read after the loop */
    while s1len != 0 {
        s1len -= 1;
        let mlen: c_int = pg_mblen_unbounded(ptr1);

        memcpy(ptr_ret as *mut c_void, ptr1 as *const c_void, mlen as usize);
        ptr_ret = ptr_ret.offset(mlen as isize);
        ptr1 = ptr1.offset(mlen as isize);
    }

    ptr2start = VARDATA_ANY(string2);
    ptr2 = ptr2start;
    ptr2end = ptr2.offset(s2len as isize);

    /* while (m--); m is not read after the loop */
    while m != 0 {
        m -= 1;
        let mlen: c_int = pg_mblen_range(ptr2, ptr2end);

        memcpy(ptr_ret as *mut c_void, ptr2 as *const c_void, mlen as usize);
        ptr_ret = ptr_ret.offset(mlen as isize);
        ptr2 = ptr2.offset(mlen as isize);
        if core::ptr::eq(ptr2, ptr2end) {
            /* wrap around at end of s2 */
            ptr2 = ptr2start;
        }
    }

    /* the ptrdiff_t is converted to the macro's uint32 */
    SET_VARSIZE(ret, ptr_ret.offset_from(ret as *mut c_char) as Size);

    PointerGetDatum(ret)
}

/********************************************************************
 *
 * btrim
 *
 * Syntax:
 *
 *	 text btrim(text string, text set)
 *
 * Purpose:
 *
 *	 Returns string with characters removed from the front and back
 *	 up to the first character not in set.
 *
 ********************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btrim(fcinfo: FunctionCallInfo) -> Datum {
    let string: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let set: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let ret: *mut text;

    /* each Size length is converted to dotrim()'s int parameter */
    ret = dotrim(
        VARDATA_ANY(string),
        VARSIZE_ANY_EXHDR(string) as c_int,
        VARDATA_ANY(set),
        VARSIZE_ANY_EXHDR(set) as c_int,
        true,
        true,
    );

    PointerGetDatum(ret)
}

/********************************************************************
 *
 * btrim1 --- btrim with set fixed as ' '
 *
 ********************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btrim1(fcinfo: FunctionCallInfo) -> Datum {
    let string: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let ret: *mut text;

    ret = dotrim(
        VARDATA_ANY(string),
        VARSIZE_ANY_EXHDR(string) as c_int,
        c" ".as_ptr(),
        1,
        true,
        true,
    );

    PointerGetDatum(ret)
}

/*
 * Common implementation for btrim, ltrim, rtrim
 */
unsafe fn dotrim(
    mut string: *const c_char,
    mut stringlen: c_int,
    set: *const c_char,
    setlen: c_int,
    doltrim: bool,
    dortrim: bool,
) -> *mut text {
    let mut i: c_int;

    /* Nothing to do if either string or set is empty */
    if stringlen > 0 && setlen > 0 {
        if pg_database_encoding_max_length() > 1 {
            /*
             * In the multibyte-encoding case, build arrays of pointers to
             * character starts, so that we can avoid inefficient checks in
             * the inner loops.
             */
            let stringchars: *mut *const c_char;
            let setchars: *mut *const c_char;
            let setend: *const c_char;
            let stringmblen: *mut c_int;
            let setmblen: *mut c_int;
            let mut stringnchars: c_int;
            let mut setnchars: c_int;
            let mut resultndx: c_int;
            let mut resultnchars: c_int;
            let mut p: *const c_char;
            let pend: *const c_char;
            let mut len: c_int;
            let mut mblen: c_int;
            let mut str_pos: *const c_char;
            let mut str_len: c_int;

            /* each int length is converted to size_t for the multiplication */
            stringchars = palloc((stringlen as usize).wrapping_mul(size_of::<*mut c_char>()))
                as *mut *const c_char;
            stringmblen =
                palloc((stringlen as usize).wrapping_mul(size_of::<c_int>())) as *mut c_int;
            stringnchars = 0;
            p = string;
            len = stringlen;
            pend = p.offset(len as isize);
            while len > 0 {
                *stringchars.offset(stringnchars as isize) = p;
                mblen = pg_mblen_range(p, pend);
                *stringmblen.offset(stringnchars as isize) = mblen;
                stringnchars += 1;
                p = p.offset(mblen as isize);
                len -= mblen;
            }

            setchars = palloc((setlen as usize).wrapping_mul(size_of::<*mut c_char>()))
                as *mut *const c_char;
            setmblen = palloc((setlen as usize).wrapping_mul(size_of::<c_int>())) as *mut c_int;
            setnchars = 0;
            p = set;
            len = setlen;
            setend = set.offset(setlen as isize);
            while len > 0 {
                *setchars.offset(setnchars as isize) = p;
                mblen = pg_mblen_range(p, setend);
                *setmblen.offset(setnchars as isize) = mblen;
                setnchars += 1;
                p = p.offset(mblen as isize);
                len -= mblen;
            }

            resultndx = 0; /* index in stringchars[] */
            resultnchars = stringnchars;

            if doltrim {
                while resultnchars > 0 {
                    str_pos = *stringchars.offset(resultndx as isize);
                    str_len = *stringmblen.offset(resultndx as isize);
                    i = 0;
                    while i < setnchars {
                        if str_len == *setmblen.offset(i as isize)
                            && memcmp(
                                str_pos as *const c_void,
                                *setchars.offset(i as isize) as *const c_void,
                                str_len as usize,
                            ) == 0
                        {
                            break;
                        }
                        i += 1;
                    }
                    if i >= setnchars {
                        break; /* no match here */
                    }
                    string = string.offset(str_len as isize);
                    stringlen -= str_len;
                    resultndx += 1;
                    resultnchars -= 1;
                }
            }

            if dortrim {
                while resultnchars > 0 {
                    str_pos = *stringchars.offset((resultndx + resultnchars - 1) as isize);
                    str_len = *stringmblen.offset((resultndx + resultnchars - 1) as isize);
                    i = 0;
                    while i < setnchars {
                        if str_len == *setmblen.offset(i as isize)
                            && memcmp(
                                str_pos as *const c_void,
                                *setchars.offset(i as isize) as *const c_void,
                                str_len as usize,
                            ) == 0
                        {
                            break;
                        }
                        i += 1;
                    }
                    if i >= setnchars {
                        break; /* no match here */
                    }
                    stringlen -= str_len;
                    resultnchars -= 1;
                }
            }

            pfree(stringchars as *mut c_void);
            pfree(stringmblen as *mut c_void);
            pfree(setchars as *mut c_void);
            pfree(setmblen as *mut c_void);
        } else {
            /*
             * In the single-byte-encoding case, we don't need such overhead.
             */
            if doltrim {
                while stringlen > 0 {
                    let str_ch: c_char = *string;

                    i = 0;
                    while i < setlen {
                        if str_ch == *set.offset(i as isize) {
                            break;
                        }
                        i += 1;
                    }
                    if i >= setlen {
                        break; /* no match here */
                    }
                    string = string.add(1);
                    stringlen -= 1;
                }
            }

            if dortrim {
                while stringlen > 0 {
                    let str_ch: c_char = *string.offset((stringlen - 1) as isize);

                    i = 0;
                    while i < setlen {
                        if str_ch == *set.offset(i as isize) {
                            break;
                        }
                        i += 1;
                    }
                    if i >= setlen {
                        break; /* no match here */
                    }
                    stringlen -= 1;
                }
            }
        }
    }

    /* Return selected portion of string */
    cstring_to_text_with_len(string, stringlen)
}

/*
 * Common implementation for bytea versions of btrim, ltrim, rtrim
 */
unsafe fn dobyteatrim(
    string: *mut bytea,
    set: *mut bytea,
    doltrim: bool,
    dortrim: bool,
) -> *mut bytea {
    let ret: *mut bytea;
    let mut ptr: *mut c_char;
    let mut end: *mut c_char;
    let mut ptr2: *mut c_char;
    let ptr2start: *mut c_char;
    let end2: *mut c_char;
    let mut m: c_int;
    let stringlen: c_int;
    let setlen: c_int;

    /* each Size is converted to int by the assignment */
    stringlen = VARSIZE_ANY_EXHDR(string) as c_int;
    setlen = VARSIZE_ANY_EXHDR(set) as c_int;

    if stringlen <= 0 || setlen <= 0 {
        return string;
    }

    m = stringlen;
    ptr = VARDATA_ANY(string);
    end = ptr.offset(stringlen as isize).offset(-1);
    ptr2start = VARDATA_ANY(set);
    end2 = ptr2start.offset(setlen as isize).offset(-1);

    /*
     * ptr2 can step one past end2, and end one before the first byte; such
     * a pointer is compared but never dereferenced, so the steps are
     * written with wrapping_add() and wrapping_sub().
     */
    if doltrim {
        while m > 0 {
            ptr2 = ptr2start;
            while ptr2 <= end2 {
                if *ptr == *ptr2 {
                    break;
                }
                ptr2 = ptr2.wrapping_add(1);
            }
            if ptr2 > end2 {
                break;
            }
            ptr = ptr.wrapping_add(1);
            m -= 1;
        }
    }

    if dortrim {
        while m > 0 {
            ptr2 = ptr2start;
            while ptr2 <= end2 {
                if *end == *ptr2 {
                    break;
                }
                ptr2 = ptr2.wrapping_add(1);
            }
            if ptr2 > end2 {
                break;
            }
            end = end.wrapping_sub(1);
            m -= 1;
        }
    }

    /* the int sum is converted to Size, palloc()'s and the macro's type */
    ret = palloc((VARHDRSZ + m) as Size) as *mut bytea;
    SET_VARSIZE(ret, (VARHDRSZ + m) as Size);
    memcpy(
        VARDATA(ret) as *mut c_void,
        ptr as *const c_void,
        m as usize,
    );
    ret
}

/********************************************************************
 *
 * byteatrim
 *
 * Syntax:
 *
 *	 bytea byteatrim(bytea string, bytea set)
 *
 * Purpose:
 *
 *	 Returns string with characters removed from the front and back
 *	 up to the first character not in set.
 *
 * Cloned from btrim and modified as required.
 ********************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn byteatrim(fcinfo: FunctionCallInfo) -> Datum {
    let string: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let set: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 1);
    let ret: *mut bytea;

    ret = dobyteatrim(string, set, true, true);

    PointerGetDatum(ret)
}

/********************************************************************
 *
 * bytealtrim
 *
 * Syntax:
 *
 *	 bytea bytealtrim(bytea string, bytea set)
 *
 * Purpose:
 *
 *	 Returns string with initial characters removed up to the first
 *	 character not in set.
 *
 ********************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bytealtrim(fcinfo: FunctionCallInfo) -> Datum {
    let string: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let set: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 1);
    let ret: *mut bytea;

    ret = dobyteatrim(string, set, true, false);

    PointerGetDatum(ret)
}

/********************************************************************
 *
 * byteartrim
 *
 * Syntax:
 *
 *	 bytea byteartrim(bytea string, bytea set)
 *
 * Purpose:
 *
 *	 Returns string with final characters removed after the last
 *	 character not in set.
 *
 ********************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn byteartrim(fcinfo: FunctionCallInfo) -> Datum {
    let string: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let set: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 1);
    let ret: *mut bytea;

    ret = dobyteatrim(string, set, false, true);

    PointerGetDatum(ret)
}

/********************************************************************
 *
 * ltrim
 *
 * Syntax:
 *
 *	 text ltrim(text string, text set)
 *
 * Purpose:
 *
 *	 Returns string with initial characters removed up to the first
 *	 character not in set.
 *
 ********************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ltrim(fcinfo: FunctionCallInfo) -> Datum {
    let string: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let set: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let ret: *mut text;

    /* each Size length is converted to dotrim()'s int parameter */
    ret = dotrim(
        VARDATA_ANY(string),
        VARSIZE_ANY_EXHDR(string) as c_int,
        VARDATA_ANY(set),
        VARSIZE_ANY_EXHDR(set) as c_int,
        true,
        false,
    );

    PointerGetDatum(ret)
}

/********************************************************************
 *
 * ltrim1 --- ltrim with set fixed as ' '
 *
 ********************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ltrim1(fcinfo: FunctionCallInfo) -> Datum {
    let string: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let ret: *mut text;

    ret = dotrim(
        VARDATA_ANY(string),
        VARSIZE_ANY_EXHDR(string) as c_int,
        c" ".as_ptr(),
        1,
        true,
        false,
    );

    PointerGetDatum(ret)
}

/********************************************************************
 *
 * rtrim
 *
 * Syntax:
 *
 *	 text rtrim(text string, text set)
 *
 * Purpose:
 *
 *	 Returns string with final characters removed after the last
 *	 character not in set.
 *
 ********************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rtrim(fcinfo: FunctionCallInfo) -> Datum {
    let string: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let set: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let ret: *mut text;

    /* each Size length is converted to dotrim()'s int parameter */
    ret = dotrim(
        VARDATA_ANY(string),
        VARSIZE_ANY_EXHDR(string) as c_int,
        VARDATA_ANY(set),
        VARSIZE_ANY_EXHDR(set) as c_int,
        false,
        true,
    );

    PointerGetDatum(ret)
}

/********************************************************************
 *
 * rtrim1 --- rtrim with set fixed as ' '
 *
 ********************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rtrim1(fcinfo: FunctionCallInfo) -> Datum {
    let string: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let ret: *mut text;

    ret = dotrim(
        VARDATA_ANY(string),
        VARSIZE_ANY_EXHDR(string) as c_int,
        c" ".as_ptr(),
        1,
        false,
        true,
    );

    PointerGetDatum(ret)
}

/********************************************************************
 *
 * translate
 *
 * Syntax:
 *
 *	 text translate(text string, text from, text to)
 *
 * Purpose:
 *
 *	 Returns string after replacing all occurrences of characters in from
 *	 with the corresponding character in to.  If from is longer than to,
 *	 occurrences of the extra characters in from are deleted.
 *	 Improved by Edwin Ramirez <ramirez@doc.mssm.edu>.
 *
 ********************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn translate(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(translate);
    let string: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let from: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let to: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let result: *mut text;
    let from_ptr: *mut c_char;
    let to_ptr: *mut c_char;
    let to_end: *mut c_char;
    let mut source: *mut c_char;
    let mut target: *mut c_char;
    let source_end: *const c_char;
    let from_end: *const c_char;
    let mut m: c_int;
    let fromlen: c_int;
    let tolen: c_int;
    let mut retlen: c_int;
    let mut i: c_int;
    /* uninitialized in the C; pg_mul_s32_overflow() sets it */
    let mut bytelen: c_int = 0;
    let mut len: c_int;
    let mut source_len: c_int;
    let mut from_index: c_int;

    /* each Size is converted to int by the assignment */
    m = VARSIZE_ANY_EXHDR(string) as c_int;
    if m <= 0 {
        return PointerGetDatum(string);
    }
    source = VARDATA_ANY(string);
    source_end = source.offset(m as isize);

    fromlen = VARSIZE_ANY_EXHDR(from) as c_int;
    from_ptr = VARDATA_ANY(from);
    from_end = from_ptr.offset(fromlen as isize);
    tolen = VARSIZE_ANY_EXHDR(to) as c_int;
    to_ptr = VARDATA_ANY(to);
    to_end = to_ptr.offset(tolen as isize);

    /*
     * The worst-case expansion is to substitute a max-length character for a
     * single-byte character at each position of the string.
     */
    /* the int bytelen is converted to Size by AllocSizeIsValid()'s cast */
    if unlikely(pg_mul_s32_overflow(
        pg_database_encoding_max_length(),
        m,
        &raw mut bytelen,
    )) || unlikely(pg_add_s32_overflow(bytelen, VARHDRSZ, &raw mut bytelen))
        || unlikely(!AllocSizeIsValid(bytelen as Size))
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("requested length too large")
        );
    }

    result = palloc(bytelen as Size) as *mut text;

    target = VARDATA(result);
    retlen = 0;

    while m > 0 {
        source_len = pg_mblen_range(source, source_end);
        from_index = 0;

        /* for (i = 0; i < fromlen; i += len) */
        i = 0;
        while i < fromlen {
            len = pg_mblen_range(from_ptr.offset(i as isize), from_end);
            if len == source_len
                && memcmp(
                    source as *const c_void,
                    from_ptr.offset(i as isize) as *const c_void,
                    len as usize,
                ) == 0
            {
                break;
            }

            from_index += 1;
            i += len;
        }
        if i < fromlen {
            /* substitute, or delete if no corresponding "to" character */
            let mut p: *mut c_char = to_ptr;

            i = 0;
            while i < from_index {
                if p >= to_end {
                    break;
                }
                p = p.offset(pg_mblen_range(p, to_end) as isize);
                i += 1;
            }
            if p < to_end {
                len = pg_mblen_range(p, to_end);
                memcpy(target as *mut c_void, p as *const c_void, len as usize);
                target = target.offset(len as isize);
                retlen = retlen.wrapping_add(len);
            }
        } else {
            /* no match, so copy */
            memcpy(
                target as *mut c_void,
                source as *const c_void,
                source_len as usize,
            );
            target = target.offset(source_len as isize);
            retlen = retlen.wrapping_add(source_len);
        }

        source = source.offset(source_len as isize);
        m = m.wrapping_sub(source_len);
    }

    /* the int sum is converted to the macro's Size */
    SET_VARSIZE(result, retlen.wrapping_add(VARHDRSZ) as Size);

    /*
     * The function result is probably much bigger than needed, if we're using
     * a multibyte encoding, but it's not worth reallocating it; the result
     * probably won't live long anyway.
     */

    PointerGetDatum(result)
}

/********************************************************************
 *
 * ascii
 *
 * Syntax:
 *
 *	 int ascii(text string)
 *
 * Purpose:
 *
 *	 Returns the decimal representation of the first character from
 *	 string.
 *	 If the string is empty we return 0.
 *	 If the database encoding is UTF8, we return the Unicode codepoint.
 *	 If the database encoding is any other multi-byte encoding, we
 *	 return the value of the first byte if it is an ASCII character
 *	 (range 1 .. 127), or raise an error.
 *	 For all other encodings we return the value of the first byte,
 *	 (range 1..255).
 *
 ********************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ascii(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(ascii);
    let string: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let encoding: c_int = GetDatabaseEncoding();
    let data: *mut c_uchar;
    let len: c_int;

    /* the Size is converted to int by the assignment */
    len = VARSIZE_ANY_EXHDR(string) as c_int;
    if len <= 0 {
        return Int32GetDatum(0);
    }

    data = VARDATA_ANY(string) as *mut c_uchar;

    /* the enum constant PG_UTF8 is an int in C */
    if encoding == PG_UTF8 as c_int && *data > 127 {
        /* return the code point for Unicode */

        /* the C's initializers, never read: every branch below sets both */
        #[allow(unused_assignments)]
        let mut result: c_int = 0;
        #[allow(unused_assignments)]
        let mut tbytes: c_int = 0;
        let mut i: c_int;

        /* each byte is promoted to int for the arithmetic */
        if *data >= 0xF0 {
            result = *data as c_int & 0x07;
            tbytes = 3;
        } else if *data >= 0xE0 {
            result = *data as c_int & 0x0F;
            tbytes = 2;
        } else if *data > 0xC0 {
            result = *data as c_int & 0x1f;
            tbytes = 1;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_CHARACTER_NOT_IN_REPERTOIRE),
                errmsg!(
                    "invalid byte sequence for encoding \"%s\"",
                    GetDatabaseEncodingName()
                )
            );
        }

        /* All continuation bytes are present in the input */
        if tbytes >= len {
            ereport!(
                ERROR,
                errcode(ERRCODE_CHARACTER_NOT_IN_REPERTOIRE),
                errmsg!(
                    "invalid byte sequence for encoding \"%s\"",
                    GetDatabaseEncodingName()
                )
            );
        }

        i = 1;
        while i <= tbytes {
            if unlikely((*data.offset(i as isize) as c_int & 0xC0) != 0x80) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_CHARACTER_NOT_IN_REPERTOIRE),
                    errmsg!(
                        "invalid byte sequence for encoding \"%s\"",
                        GetDatabaseEncodingName()
                    )
                );
            }
            /* at most 21 bits: no overflow */
            result = (result << 6) + (*data.offset(i as isize) as c_int & 0x3f);
            i += 1;
        }

        Int32GetDatum(result)
    } else {
        if pg_encoding_max_length(encoding) > 1 && *data > 127 {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!("requested character too large")
            );
        }

        Int32GetDatum(*data as int32)
    }
}

/********************************************************************
 *
 * chr
 *
 * Syntax:
 *
 *	 text chr(int val)
 *
 * Purpose:
 *
 *	Returns the character having the binary equivalent to val.
 *
 * For UTF8 we treat the argument as a Unicode code point.
 * For other multi-byte encodings we raise an error for arguments
 * outside the strict ASCII range (1..127).
 *
 * It's important that we don't ever return a value that is not valid
 * in the database encoding, so that this doesn't become a way for
 * invalid data to enter the database.
 *
 ********************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn chr(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(chr);
    let arg: int32 = PG_GETARG_INT32(fcinfo, 0);
    let cvalue: uint32;
    let result: *mut text;
    let encoding: c_int = GetDatabaseEncoding();

    /*
     * Error out on arguments that make no sense or that we can't validly
     * represent in the encoding.
     */
    if arg < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("character number must be positive")
        );
    } else if arg == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("null character not permitted")
        );
    }

    cvalue = arg as uint32;

    /* the enum constant PG_UTF8 is an int in C */
    if encoding == PG_UTF8 as c_int && cvalue > 127 {
        /* for Unicode we treat the argument as a code point */
        let bytes: c_int;
        let wch: *mut c_uchar;

        /*
         * We only allow valid Unicode code points; per RFC3629 that stops at
         * U+10FFFF, even though 4-byte UTF8 sequences can hold values up to
         * U+1FFFFF.
         */
        if cvalue > 0x0010ffff {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!("requested character too large for encoding: %u", cvalue)
            );
        }

        if cvalue > 0xffff {
            bytes = 4;
        } else if cvalue > 0x07ff {
            bytes = 3;
        } else {
            bytes = 2;
        }

        /* the int sum is converted to Size, palloc()'s and the macro's type */
        result = palloc((VARHDRSZ + bytes) as Size) as *mut text;
        SET_VARSIZE(result, (VARHDRSZ + bytes) as Size);
        wch = VARDATA(result) as *mut c_uchar;

        /* each uint32 is converted to unsigned char by the assignment */
        if bytes == 2 {
            *wch.add(0) = (0xC0 | ((cvalue >> 6) & 0x1F)) as c_uchar;
            *wch.add(1) = (0x80 | (cvalue & 0x3F)) as c_uchar;
        } else if bytes == 3 {
            *wch.add(0) = (0xE0 | ((cvalue >> 12) & 0x0F)) as c_uchar;
            *wch.add(1) = (0x80 | ((cvalue >> 6) & 0x3F)) as c_uchar;
            *wch.add(2) = (0x80 | (cvalue & 0x3F)) as c_uchar;
        } else {
            *wch.add(0) = (0xF0 | ((cvalue >> 18) & 0x07)) as c_uchar;
            *wch.add(1) = (0x80 | ((cvalue >> 12) & 0x3F)) as c_uchar;
            *wch.add(2) = (0x80 | ((cvalue >> 6) & 0x3F)) as c_uchar;
            *wch.add(3) = (0x80 | (cvalue & 0x3F)) as c_uchar;
        }

        /*
         * The preceding range check isn't sufficient, because UTF8 excludes
         * Unicode "surrogate pair" codes.  Make sure what we created is valid
         * UTF8.
         */
        if !pg_utf8_islegal(wch, bytes) {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!("requested character not valid for encoding: %u", cvalue)
            );
        }
    } else {
        let is_mb: bool;

        is_mb = pg_encoding_max_length(encoding) > 1;

        if (is_mb && (cvalue > 127)) || (!is_mb && (cvalue > 255)) {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!("requested character too large for encoding: %u", cvalue)
            );
        }

        /* the int sum is converted to Size, palloc()'s and the macro's type */
        result = palloc((VARHDRSZ + 1) as Size) as *mut text;
        SET_VARSIZE(result, (VARHDRSZ + 1) as Size);
        *VARDATA(result) = cvalue as c_char;
    }

    PointerGetDatum(result)
}

/********************************************************************
 *
 * repeat
 *
 * Syntax:
 *
 *	 text repeat(text string, int val)
 *
 * Purpose:
 *
 *	Repeat string by val.
 *
 ********************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn repeat(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(repeat);
    let string: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let mut count: int32 = PG_GETARG_INT32(fcinfo, 1);
    let result: *mut text;
    let slen: c_int;
    /* uninitialized in the C; pg_mul_s32_overflow() sets it */
    let mut tlen: c_int = 0;
    let mut i: c_int;
    let mut cp: *mut c_char;
    let sp: *mut c_char;

    if count < 0 {
        count = 0;
    }

    /* the Size is converted to int by the assignment */
    slen = VARSIZE_ANY_EXHDR(string) as c_int;

    /* the int tlen is converted to Size by AllocSizeIsValid()'s cast */
    if unlikely(pg_mul_s32_overflow(count, slen, &raw mut tlen))
        || unlikely(pg_add_s32_overflow(tlen, VARHDRSZ, &raw mut tlen))
        || unlikely(!AllocSizeIsValid(tlen as Size))
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("requested length too large")
        );
    }

    result = palloc(tlen as Size) as *mut text;

    SET_VARSIZE(result, tlen as Size);
    cp = VARDATA(result);
    sp = VARDATA_ANY(string);
    i = 0;
    while i < count {
        memcpy(cp as *mut c_void, sp as *const c_void, slen as usize);
        cp = cp.offset(slen as isize);
        CHECK_FOR_INTERRUPTS();
        i += 1;
    }

    PointerGetDatum(result)
}
