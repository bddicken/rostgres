/*-------------------------------------------------------------------------
 *
 * varchar.rs
 *	  Functions for the built-in types char(n) and varchar(n).
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/varchar.rs
 *
 * Ported from varchar.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_void};
use core::ptr::null_mut;

use pg_sys::libc::{memcmp, memcpy, memset, strlen};
use pg_sys::*;

use crate::varlena::{PG_GETARG_TEXT_PP_fast, pg_newlocale_from_collation_cached};

pg_check_decl!(bpcharin(_));
pg_check_decl!(bpcharout(_));
pg_check_decl!(bpcharrecv(_));
pg_check_decl!(bpcharsend(_));
pg_check_decl!(bpchar(_));
pg_check_decl!(char_bpchar(_));
pg_check_decl!(bpchar_name(_));
pg_check_decl!(name_bpchar(_));
pg_check_decl!(bpchartypmodin(_));
pg_check_decl!(bpchartypmodout(_));
pg_check_decl!(varcharin(_));
pg_check_decl!(varcharout(_));
pg_check_decl!(varcharrecv(_));
pg_check_decl!(varcharsend(_));
pg_check_decl!(varchar_support(_));
pg_check_decl!(varchar(_));
pg_check_decl!(varchartypmodin(_));
pg_check_decl!(varchartypmodout(_));
pg_check_decl!(bpchartruelen(_, _));
pg_check_decl!(bpcharlen(_));
pg_check_decl!(bpcharoctetlen(_));
pg_check_decl!(bpchareq(_));
pg_check_decl!(bpcharne(_));
pg_check_decl!(bpcharlt(_));
pg_check_decl!(bpcharle(_));
pg_check_decl!(bpchargt(_));
pg_check_decl!(bpcharge(_));
pg_check_decl!(bpcharcmp(_));
pg_check_decl!(bpchar_sortsupport(_));
pg_check_decl!(bpchar_larger(_));
pg_check_decl!(bpchar_smaller(_));
pg_check_decl!(hashbpchar(_));
pg_check_decl!(hashbpcharextended(_));
pg_check_decl!(bpchar_pattern_lt(_));
pg_check_decl!(bpchar_pattern_le(_));
pg_check_decl!(bpchar_pattern_ge(_));
pg_check_decl!(bpchar_pattern_gt(_));
pg_check_decl!(btbpchar_pattern_cmp(_));
pg_check_decl!(btbpchar_pattern_sortsupport(_));

/* common code for bpchartypmodin and varchartypmodin */
unsafe fn anychar_typmodin(ta: *mut ArrayType, typename: *const c_char) -> int32 {
    pg_func!(anychar_typmodin);
    let typmod: int32;
    let tl: *mut int32;
    let mut n: c_int = 0;

    tl = ArrayGetIntegerTypmods(ta, &raw mut n);

    /*
     * we're not too tense about good error message here because grammar
     * shouldn't allow wrong number of modifiers for CHAR
     */
    if n != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid type modifier")
        );
    }

    if *tl < 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("length for type %s must be at least 1", typename)
        );
    }
    if *tl > MaxAttrSize {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("length for type %s cannot exceed %d", typename, MaxAttrSize)
        );
    }

    /*
     * For largely historical reasons, the typmod is VARHDRSZ plus the number
     * of characters; there is enough client-side code that knows about that
     * that we'd better not change it.
     */
    typmod = VARHDRSZ.wrapping_add(*tl);

    typmod
}

/* common code for bpchartypmodout and varchartypmodout */
unsafe fn anychar_typmodout(typmod: int32) -> *mut c_char {
    let res: *mut c_char = palloc(64) as *mut c_char;

    if typmod > VARHDRSZ {
        snprintf!(res, 64, "(%d)", typmod.wrapping_sub(VARHDRSZ) as c_int);
    } else {
        *res = b'\0' as c_char;
    }

    res
}

/*
 * CHAR() and VARCHAR() types are part of the SQL standard. CHAR()
 * is for blank-padded string whose length is specified in CREATE TABLE.
 * VARCHAR is for storing string whose length is at most the length specified
 * at CREATE TABLE time.
 *
 * It's hard to implement these types because we cannot figure out
 * the length of the type from the type itself. I changed (hopefully all) the
 * fmgr calls that invoke input functions of a data type to supply the
 * length also. (eg. in INSERTs, we have the tupleDescriptor which contains
 * the length of the attributes and hence the exact length of the char() or
 * varchar(). We pass this to bpcharin() or varcharin().) In the case where
 * we cannot determine the length, we pass in -1 instead and the input
 * converter does not enforce any length check.
 *
 * We actually implement this as a varlena so that we don't have to pass in
 * the length for the comparison functions. (The difference between these
 * types and "text" is that we truncate and possibly blank-pad the string
 * at insertion time.)
 *
 *															  - ay 6/95
 */

/*****************************************************************************
 *	 bpchar - char()														 *
 *****************************************************************************/

/*
 * bpchar_input -- common guts of bpcharin and bpcharrecv
 *
 * s is the input text of length len (may not be null-terminated)
 * atttypmod is the typmod value to apply
 *
 * Note that atttypmod is measured in characters, which
 * is not necessarily the same as the number of bytes.
 *
 * If the input string is too long, raise an error, unless the extra
 * characters are spaces, in which case they're truncated.  (per SQL)
 *
 * If escontext points to an ErrorSaveContext node, that is filled instead
 * of throwing an error; the caller must check SOFT_ERROR_OCCURRED()
 * to detect errors.
 */
unsafe fn bpchar_input(
    s: *const c_char,
    mut len: usize,
    atttypmod: int32,
    escontext: *mut Node,
) -> *mut BpChar {
    pg_func!(bpchar_input);
    let result: *mut BpChar;
    let r: *mut c_char;
    let mut maxlen: usize;

    /* If typmod is -1 (or invalid), use the actual string length */
    if atttypmod < VARHDRSZ as int32 {
        maxlen = len;
    } else {
        let charlen: usize; /* number of CHARACTERS in the input */

        maxlen = atttypmod.wrapping_sub(VARHDRSZ) as usize;
        charlen = pg_mbstrlen_with_len(s, len as c_int) as usize;
        if charlen > maxlen {
            /* Verify that extra characters are spaces, and clip them off */
            let mbmaxlen: usize = pg_mbcharcliplen(s, len as c_int, maxlen as c_int) as usize;
            let mut j: usize;

            /*
             * at this point, len is the actual BYTE length of the input
             * string, maxlen is the max number of CHARACTERS allowed for this
             * bpchar type, mbmaxlen is the length in BYTES of those chars.
             */
            j = mbmaxlen;
            while j < len {
                if *s.add(j) != b' ' as c_char {
                    ereturn!(
                        escontext,
                        null_mut(),
                        errcode(ERRCODE_STRING_DATA_RIGHT_TRUNCATION),
                        errmsg!("value too long for type character(%zu)", maxlen)
                    );
                }
                j += 1;
            }

            /*
             * Now we set maxlen to the necessary byte length, not the number
             * of CHARACTERS!
             */
            /* maxlen = len = mbmaxlen; */
            len = mbmaxlen;
            maxlen = len;
        } else {
            /*
             * Now we set maxlen to the necessary byte length, not the number
             * of CHARACTERS!
             */
            maxlen = len.wrapping_add(maxlen.wrapping_sub(charlen));
        }
    }

    result = palloc(maxlen.wrapping_add(VARHDRSZ as usize)) as *mut BpChar;
    SET_VARSIZE(result, maxlen.wrapping_add(VARHDRSZ as usize));
    r = VARDATA(result);
    /* PERF: memcpy() in 19.0; see pg_sys's memcpy_small() */
    memcpy_small(r as *mut c_void, s as *const c_void, len);

    /* blank pad the string if necessary */
    if maxlen > len {
        memset(r.add(len) as *mut c_void, b' ' as c_int, maxlen - len);
    }

    result
}

/*
 * Convert a C string to CHARACTER internal representation.  atttypmod
 * is the declared length of the type plus VARHDRSZ.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bpcharin(fcinfo: FunctionCallInfo) -> Datum {
    let s: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    #[cfg(NOT_USED)]
    let typelem: Oid = PG_GETARG_OID(fcinfo, 1);
    let atttypmod: int32 = PG_GETARG_INT32(fcinfo, 2);
    let result: *mut BpChar;

    result = bpchar_input(s, strlen(s), atttypmod, (*fcinfo).context);
    PointerGetDatum(result)
}

/*
 * Convert a CHARACTER value to a C string.
 *
 * Uses the text conversion functions, which is only appropriate if BpChar
 * and text are equivalent types.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bpcharout(fcinfo: FunctionCallInfo) -> Datum {
    let txt: Datum = PG_GETARG_DATUM(fcinfo, 0);

    CStringGetDatum(TextDatumGetCString(txt))
}

/*
 *		bpcharrecv			- converts external binary format to bpchar
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bpcharrecv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    #[cfg(NOT_USED)]
    let typelem: Oid = PG_GETARG_OID(fcinfo, 1);
    let atttypmod: int32 = PG_GETARG_INT32(fcinfo, 2);
    let result: *mut BpChar;
    let str: *mut c_char;
    let mut nbytes: c_int = 0;

    str = pq_getmsgtext(buf, (*buf).len.wrapping_sub((*buf).cursor), &raw mut nbytes);
    result = bpchar_input(str, nbytes as usize, atttypmod, null_mut());
    pfree(str as *mut c_void);
    PointerGetDatum(result)
}

/*
 *		bpcharsend			- converts bpchar to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bpcharsend(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as textsend, so share code */
    textsend(fcinfo)
}

/*
 * Converts a CHARACTER type to the specified size.
 *
 * maxlen is the typmod, ie, declared length plus VARHDRSZ bytes.
 * isExplicit is true if this is for an explicit cast to char(N).
 *
 * Truncation rules: for an explicit cast, silently truncate to the given
 * length; for an implicit cast, raise error unless extra characters are
 * all spaces.  (This is sort-of per SQL: the spec would actually have us
 * raise a "completion condition" for the explicit cast case, but Postgres
 * hasn't got such a concept.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bpchar(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(bpchar);
    let source: *mut BpChar = PG_GETARG_BPCHAR_PP(fcinfo, 0);
    let mut maxlen: int32 = PG_GETARG_INT32(fcinfo, 1);
    let isExplicit: bool = PG_GETARG_BOOL(fcinfo, 2);
    let result: *mut BpChar;
    let mut len: int32;
    let r: *mut c_char;
    let s: *mut c_char;
    let mut i: c_int;
    let charlen: c_int; /* number of characters in the input string +
     * VARHDRSZ */

    /* No work if typmod is invalid */
    if maxlen < VARHDRSZ as int32 {
        return PointerGetDatum(source);
    }

    maxlen -= VARHDRSZ;

    len = VARSIZE_ANY_EXHDR(source) as int32;
    s = VARDATA_ANY(source);

    charlen = pg_mbstrlen_with_len(s, len);

    /* No work if supplied data matches typmod already */
    if charlen == maxlen {
        return PointerGetDatum(source);
    }

    if charlen > maxlen {
        /* Verify that extra characters are spaces, and clip them off */
        let maxmblen: usize;

        maxmblen = pg_mbcharcliplen(s, len, maxlen) as usize;

        if !isExplicit {
            i = maxmblen as c_int;
            while i < len {
                if *s.offset(i as isize) != b' ' as c_char {
                    ereturn!(
                        (*fcinfo).context,
                        0 as Datum,
                        errcode(ERRCODE_STRING_DATA_RIGHT_TRUNCATION),
                        errmsg!("value too long for type character(%d)", maxlen)
                    );
                }
                i += 1;
            }
        }

        len = maxmblen as int32;

        /*
         * At this point, maxlen is the necessary byte length, not the number
         * of CHARACTERS!
         */
        maxlen = len;
    } else {
        /*
         * At this point, maxlen is the necessary byte length, not the number
         * of CHARACTERS!
         */
        maxlen = len.wrapping_add(maxlen.wrapping_sub(charlen));
    }

    Assert!(maxlen >= len);

    /* int32 + int32 is computed in int32 and then converted to Size */
    result = palloc(maxlen.wrapping_add(VARHDRSZ) as Size) as *mut BpChar;
    SET_VARSIZE(result, maxlen.wrapping_add(VARHDRSZ) as Size);
    r = VARDATA(result);

    /* PERF: memcpy() in 19.0; see pg_sys's memcpy_small() */
    memcpy_small(r as *mut c_void, s as *const c_void, len as usize);

    /* blank pad the string if necessary */
    if maxlen > len {
        memset(
            r.offset(len as isize) as *mut c_void,
            b' ' as c_int,
            maxlen.wrapping_sub(len) as usize,
        );
    }

    PointerGetDatum(result)
}

/*
 * char_bpchar()
 * Convert char to bpchar(1).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn char_bpchar(fcinfo: FunctionCallInfo) -> Datum {
    let c: c_char = PG_GETARG_CHAR(fcinfo, 0);
    let result: *mut BpChar;

    result = palloc((VARHDRSZ + 1) as Size) as *mut BpChar;

    SET_VARSIZE(result, (VARHDRSZ + 1) as Size);
    *(VARDATA(result)) = c;

    PointerGetDatum(result)
}

/*
 * bpchar_name()
 * Converts a bpchar() type to a NameData type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bpchar_name(fcinfo: FunctionCallInfo) -> Datum {
    let s: *mut BpChar = PG_GETARG_BPCHAR_PP(fcinfo, 0);
    let s_data: *mut c_char;
    let result: Name;
    let mut len: c_int;

    len = VARSIZE_ANY_EXHDR(s) as c_int;
    s_data = VARDATA_ANY(s);

    /* Truncate oversize input */
    if len >= NAMEDATALEN {
        len = pg_mbcliplen(s_data, len, NAMEDATALEN - 1);
    }

    /* Remove trailing blanks */
    while len > 0 {
        if *s_data.offset((len - 1) as isize) != b' ' as c_char {
            break;
        }
        len -= 1;
    }

    /* We use palloc0 here to ensure result is zero-padded */
    result = palloc0(NAMEDATALEN as Size) as Name;
    memcpy(
        NameStr(result) as *mut c_void,
        s_data as *const c_void,
        len as usize,
    );

    NameGetDatum(result)
}

/*
 * name_bpchar()
 * Converts a NameData type to a bpchar type.
 *
 * Uses the text conversion functions, which is only appropriate if BpChar
 * and text are equivalent types.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn name_bpchar(fcinfo: FunctionCallInfo) -> Datum {
    let s: Name = PG_GETARG_NAME(fcinfo, 0);
    let result: *mut BpChar;

    result = cstring_to_text(NameStr(s)) as *mut BpChar;
    PointerGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bpchartypmodin(fcinfo: FunctionCallInfo) -> Datum {
    let ta: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);

    Int32GetDatum(anychar_typmodin(ta, c"char".as_ptr()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bpchartypmodout(fcinfo: FunctionCallInfo) -> Datum {
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 0);

    CStringGetDatum(anychar_typmodout(typmod))
}

/*****************************************************************************
 *	 varchar - varchar(n)
 *
 * Note: varchar piggybacks on type text for most operations, and so has no
 * C-coded functions except for I/O and typmod checking.
 *****************************************************************************/

/*
 * varchar_input -- common guts of varcharin and varcharrecv
 *
 * s is the input text of length len (may not be null-terminated)
 * atttypmod is the typmod value to apply
 *
 * Note that atttypmod is measured in characters, which
 * is not necessarily the same as the number of bytes.
 *
 * If the input string is too long, raise an error, unless the extra
 * characters are spaces, in which case they're truncated.  (per SQL)
 *
 * If escontext points to an ErrorSaveContext node, that is filled instead
 * of throwing an error; the caller must check SOFT_ERROR_OCCURRED()
 * to detect errors.
 */
unsafe fn varchar_input(
    s: *const c_char,
    mut len: usize,
    atttypmod: int32,
    escontext: *mut Node,
) -> *mut VarChar {
    pg_func!(varchar_input);
    let result: *mut VarChar;
    let maxlen: usize;

    /* int32 - int32, converted to size_t: an invalid typmod gives a huge value */
    maxlen = atttypmod.wrapping_sub(VARHDRSZ) as usize;

    if atttypmod >= VARHDRSZ as int32 && len > maxlen {
        /* Verify that extra characters are spaces, and clip them off */
        let mbmaxlen: usize = pg_mbcharcliplen(s, len as c_int, maxlen as c_int) as usize;
        let mut j: usize;

        j = mbmaxlen;
        while j < len {
            if *s.add(j) != b' ' as c_char {
                ereturn!(
                    escontext,
                    null_mut(),
                    errcode(ERRCODE_STRING_DATA_RIGHT_TRUNCATION),
                    errmsg!("value too long for type character varying(%zu)", maxlen)
                );
            }
            j += 1;
        }

        len = mbmaxlen;
    }

    /*
     * We can use cstring_to_text_with_len because VarChar and text are
     * binary-compatible types.
     */
    result = cstring_to_text_with_len(s, len as c_int) as *mut VarChar;
    result
}

/*
 * Convert a C string to VARCHAR internal representation.  atttypmod
 * is the declared length of the type plus VARHDRSZ.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn varcharin(fcinfo: FunctionCallInfo) -> Datum {
    let s: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    #[cfg(NOT_USED)]
    let typelem: Oid = PG_GETARG_OID(fcinfo, 1);
    let atttypmod: int32 = PG_GETARG_INT32(fcinfo, 2);
    let result: *mut VarChar;

    result = varchar_input(s, strlen(s), atttypmod, (*fcinfo).context);
    PointerGetDatum(result)
}

/*
 * Convert a VARCHAR value to a C string.
 *
 * Uses the text to C string conversion function, which is only appropriate
 * if VarChar and text are equivalent types.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn varcharout(fcinfo: FunctionCallInfo) -> Datum {
    let txt: Datum = PG_GETARG_DATUM(fcinfo, 0);

    CStringGetDatum(TextDatumGetCString(txt))
}

/*
 *		varcharrecv			- converts external binary format to varchar
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn varcharrecv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    #[cfg(NOT_USED)]
    let typelem: Oid = PG_GETARG_OID(fcinfo, 1);
    let atttypmod: int32 = PG_GETARG_INT32(fcinfo, 2);
    let result: *mut VarChar;
    let str: *mut c_char;
    let mut nbytes: c_int = 0;

    str = pq_getmsgtext(buf, (*buf).len.wrapping_sub((*buf).cursor), &raw mut nbytes);
    result = varchar_input(str, nbytes as usize, atttypmod, null_mut());
    pfree(str as *mut c_void);
    PointerGetDatum(result)
}

/*
 *		varcharsend			- converts varchar to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn varcharsend(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as textsend, so share code */
    textsend(fcinfo)
}

/*
 * varchar_support()
 *
 * Planner support function for the varchar() length coercion function.
 *
 * Currently, the only interesting thing we can do is flatten calls that set
 * the new maximum length >= the previous maximum length.  We can ignore the
 * isExplicit argument, since that only affects truncation cases.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn varchar_support(fcinfo: FunctionCallInfo) -> Datum {
    let rawreq: *mut Node = PG_GETARG_POINTER(fcinfo, 0) as *mut Node;
    let mut ret: *mut Node = null_mut();

    if IsA(rawreq, T_SupportRequestSimplify) {
        let req: *mut SupportRequestSimplify = rawreq as *mut SupportRequestSimplify;
        let expr: *mut FuncExpr = (*req).fcall;
        let typmod: *mut Node;

        Assert!(list_length((*expr).args) >= 2);

        typmod = *lsecond((*expr).args) as *mut Node;

        if IsA(typmod, T_Const) && !(*(typmod as *mut Const)).constisnull {
            let source: *mut Node = *linitial((*expr).args) as *mut Node;
            let old_typmod: int32 = exprTypmod(source);
            let new_typmod: int32 = DatumGetInt32((*(typmod as *mut Const)).constvalue);
            let old_max: int32 = old_typmod.wrapping_sub(VARHDRSZ);
            let new_max: int32 = new_typmod.wrapping_sub(VARHDRSZ);

            if new_typmod < 0 || (old_typmod >= 0 && old_max <= new_max) {
                ret = relabel_to_typmod(source, new_typmod);
            }
        }
    }

    PointerGetDatum(ret)
}

/*
 * Converts a VARCHAR type to the specified size.
 *
 * maxlen is the typmod, ie, declared length plus VARHDRSZ bytes.
 * isExplicit is true if this is for an explicit cast to varchar(N).
 *
 * Truncation rules: for an explicit cast, silently truncate to the given
 * length; for an implicit cast, raise error unless extra characters are
 * all spaces.  (This is sort-of per SQL: the spec would actually have us
 * raise a "completion condition" for the explicit cast case, but Postgres
 * hasn't got such a concept.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn varchar(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(varchar);
    let source: *mut VarChar = PG_GETARG_VARCHAR_PP(fcinfo, 0);
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 1);
    let isExplicit: bool = PG_GETARG_BOOL(fcinfo, 2);
    let len: int32;
    let maxlen: int32;
    let maxmblen: usize;
    let mut i: c_int;
    let s_data: *mut c_char;

    len = VARSIZE_ANY_EXHDR(source) as int32;
    s_data = VARDATA_ANY(source);
    maxlen = typmod.wrapping_sub(VARHDRSZ);

    /* No work if typmod is invalid or supplied data fits it already */
    if maxlen < 0 || len <= maxlen {
        return PointerGetDatum(source);
    }

    /* only reach here if string is too long... */

    /* truncate multibyte string preserving multibyte boundary */
    maxmblen = pg_mbcharcliplen(s_data, len, maxlen) as usize;

    if !isExplicit {
        i = maxmblen as c_int;
        while i < len {
            if *s_data.offset(i as isize) != b' ' as c_char {
                ereturn!(
                    (*fcinfo).context,
                    0 as Datum,
                    errcode(ERRCODE_STRING_DATA_RIGHT_TRUNCATION),
                    errmsg!("value too long for type character varying(%d)", maxlen)
                );
            }
            i += 1;
        }
    }

    PointerGetDatum(cstring_to_text_with_len(s_data, maxmblen as c_int) as *mut VarChar)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn varchartypmodin(fcinfo: FunctionCallInfo) -> Datum {
    let ta: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);

    Int32GetDatum(anychar_typmodin(ta, c"varchar".as_ptr()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn varchartypmodout(fcinfo: FunctionCallInfo) -> Datum {
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 0);

    CStringGetDatum(anychar_typmodout(typmod))
}

/*****************************************************************************
 * Exported functions
 *****************************************************************************/

/* "True" length (not counting trailing blanks) of a BpChar */
#[inline(always)]
unsafe fn bcTruelen(arg: *mut BpChar) -> c_int {
    /* PERF: bpchartruelen() in 19.0; see pg_sys's bpchar_truelen_fast() */
    bpchar_truelen_fast(VARDATA_ANY(arg), VARSIZE_ANY_EXHDR(arg) as c_int)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bpchartruelen(s: *mut c_char, len: c_int) -> c_int {
    /*
     * Note that we rely on the assumption that ' ' is a singleton unit on
     * every supported multibyte server encoding.
     */
    /*
     * PERF: 19.0 tests one byte at a time from the end here; see pg_sys's
     * bpchar_truelen_fast(), which returns the same length.
     */
    bpchar_truelen_fast(s, len)
}

/*
 * PERF: PG_GETARG_BPCHAR_PP() (pg_detoast_datum_packed()) without the call
 * when the argument is a plain or short-header varlena, which that function
 * returns unchanged; see varlena.rs's DatumGetTextPP_fast().
 */
#[inline(always)]
unsafe fn PG_GETARG_BPCHAR_PP_fast(fcinfo: FunctionCallInfo, n: usize) -> *mut BpChar {
    PG_GETARG_TEXT_PP_fast(fcinfo, n) as *mut BpChar
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bpcharlen(fcinfo: FunctionCallInfo) -> Datum {
    let arg: *mut BpChar = PG_GETARG_BPCHAR_PP(fcinfo, 0);
    let mut len: c_int;

    /* get number of bytes, ignoring trailing spaces */
    len = bcTruelen(arg);

    /* in multibyte encoding, convert to number of characters */
    if pg_database_encoding_max_length() != 1 {
        len = pg_mbstrlen_with_len(VARDATA_ANY(arg), len);
    }

    Int32GetDatum(len)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bpcharoctetlen(fcinfo: FunctionCallInfo) -> Datum {
    let arg: Datum = PG_GETARG_DATUM(fcinfo, 0);

    /* We need not detoast the input at all */
    /* Size - int32 is computed in Size; PG_RETURN_INT32 converts to int32 */
    Int32GetDatum(toast_raw_datum_size(arg).wrapping_sub(VARHDRSZ as Size) as int32)
}

/*****************************************************************************
 *	Comparison Functions used for bpchar
 *
 * Note: btree indexes need these routines not to leak memory; therefore,
 * be careful to free working copies of toasted datums.  Most places don't
 * need to be so careful.
 *****************************************************************************/

unsafe fn check_collation_set(collid: Oid) {
    pg_func!(check_collation_set);
    if !OidIsValid(collid) {
        /*
         * This typically means that the parser could not resolve a conflict
         * of implicit collations, so report it that way.
         */
        ereport!(
            ERROR,
            errcode(ERRCODE_INDETERMINATE_COLLATION),
            errmsg!("could not determine which collation to use for string comparison"),
            errhint!("Use the COLLATE clause to set the collation explicitly.")
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bpchareq(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut BpChar = PG_GETARG_BPCHAR_PP_fast(fcinfo, 0);
    let arg2: *mut BpChar = PG_GETARG_BPCHAR_PP_fast(fcinfo, 1);
    let len1: c_int;
    let len2: c_int;
    let result: bool;
    let collid: Oid = PG_GET_COLLATION(fcinfo);
    let mylocale: pg_locale_t;

    check_collation_set(collid);

    len1 = bcTruelen(arg1);
    len2 = bcTruelen(arg2);

    /* PERF: pg_newlocale_from_collation() in 19.0; see varlena.rs */
    mylocale = pg_newlocale_from_collation_cached(collid);

    if (*mylocale).deterministic {
        /*
         * Since we only care about equality or not-equality, we can avoid all
         * the expense of strcoll() here, and just do bitwise comparison.
         */
        if len1 != len2 {
            result = false;
        } else {
            /* PERF: memcmp(...) == 0 in 19.0; see pg_sys's memeq_small() */
            result = memeq_small(
                VARDATA_ANY(arg1) as *const c_void,
                VARDATA_ANY(arg2) as *const c_void,
                len1 as usize,
            );
        }
    } else {
        result = varstr_cmp(VARDATA_ANY(arg1), len1, VARDATA_ANY(arg2), len2, collid) == 0;
    }

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bpcharne(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut BpChar = PG_GETARG_BPCHAR_PP_fast(fcinfo, 0);
    let arg2: *mut BpChar = PG_GETARG_BPCHAR_PP_fast(fcinfo, 1);
    let len1: c_int;
    let len2: c_int;
    let result: bool;
    let collid: Oid = PG_GET_COLLATION(fcinfo);
    let mylocale: pg_locale_t;

    check_collation_set(collid);

    len1 = bcTruelen(arg1);
    len2 = bcTruelen(arg2);

    /* PERF: pg_newlocale_from_collation() in 19.0; see varlena.rs */
    mylocale = pg_newlocale_from_collation_cached(collid);

    if (*mylocale).deterministic {
        /*
         * Since we only care about equality or not-equality, we can avoid all
         * the expense of strcoll() here, and just do bitwise comparison.
         */
        if len1 != len2 {
            result = true;
        } else {
            /* PERF: memcmp(...) != 0 in 19.0; see pg_sys's memeq_small() */
            result = !memeq_small(
                VARDATA_ANY(arg1) as *const c_void,
                VARDATA_ANY(arg2) as *const c_void,
                len1 as usize,
            );
        }
    } else {
        result = varstr_cmp(VARDATA_ANY(arg1), len1, VARDATA_ANY(arg2), len2, collid) != 0;
    }

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bpcharlt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut BpChar = PG_GETARG_BPCHAR_PP_fast(fcinfo, 0);
    let arg2: *mut BpChar = PG_GETARG_BPCHAR_PP_fast(fcinfo, 1);
    let len1: c_int;
    let len2: c_int;
    let cmp: c_int;

    len1 = bcTruelen(arg1);
    len2 = bcTruelen(arg2);

    cmp = varstr_cmp(
        VARDATA_ANY(arg1),
        len1,
        VARDATA_ANY(arg2),
        len2,
        PG_GET_COLLATION(fcinfo),
    );

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(cmp < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bpcharle(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut BpChar = PG_GETARG_BPCHAR_PP_fast(fcinfo, 0);
    let arg2: *mut BpChar = PG_GETARG_BPCHAR_PP_fast(fcinfo, 1);
    let len1: c_int;
    let len2: c_int;
    let cmp: c_int;

    len1 = bcTruelen(arg1);
    len2 = bcTruelen(arg2);

    cmp = varstr_cmp(
        VARDATA_ANY(arg1),
        len1,
        VARDATA_ANY(arg2),
        len2,
        PG_GET_COLLATION(fcinfo),
    );

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(cmp <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bpchargt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut BpChar = PG_GETARG_BPCHAR_PP_fast(fcinfo, 0);
    let arg2: *mut BpChar = PG_GETARG_BPCHAR_PP_fast(fcinfo, 1);
    let len1: c_int;
    let len2: c_int;
    let cmp: c_int;

    len1 = bcTruelen(arg1);
    len2 = bcTruelen(arg2);

    cmp = varstr_cmp(
        VARDATA_ANY(arg1),
        len1,
        VARDATA_ANY(arg2),
        len2,
        PG_GET_COLLATION(fcinfo),
    );

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(cmp > 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bpcharge(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut BpChar = PG_GETARG_BPCHAR_PP_fast(fcinfo, 0);
    let arg2: *mut BpChar = PG_GETARG_BPCHAR_PP_fast(fcinfo, 1);
    let len1: c_int;
    let len2: c_int;
    let cmp: c_int;

    len1 = bcTruelen(arg1);
    len2 = bcTruelen(arg2);

    cmp = varstr_cmp(
        VARDATA_ANY(arg1),
        len1,
        VARDATA_ANY(arg2),
        len2,
        PG_GET_COLLATION(fcinfo),
    );

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(cmp >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bpcharcmp(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut BpChar = PG_GETARG_BPCHAR_PP_fast(fcinfo, 0);
    let arg2: *mut BpChar = PG_GETARG_BPCHAR_PP_fast(fcinfo, 1);
    let len1: c_int;
    let len2: c_int;
    let cmp: c_int;

    len1 = bcTruelen(arg1);
    len2 = bcTruelen(arg2);

    cmp = varstr_cmp(
        VARDATA_ANY(arg1),
        len1,
        VARDATA_ANY(arg2),
        len2,
        PG_GET_COLLATION(fcinfo),
    );

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    Int32GetDatum(cmp)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bpchar_sortsupport(fcinfo: FunctionCallInfo) -> Datum {
    let ssup: SortSupport = PG_GETARG_POINTER(fcinfo, 0) as SortSupport;
    let collid: Oid = (*ssup).ssup_collation;
    let oldcontext: MemoryContext;

    oldcontext = MemoryContextSwitchTo((*ssup).ssup_cxt);

    /* Use generic string SortSupport */
    varstr_sortsupport(ssup, BPCHAROID as Oid, collid);

    MemoryContextSwitchTo(oldcontext);

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bpchar_larger(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut BpChar = PG_GETARG_BPCHAR_PP(fcinfo, 0);
    let arg2: *mut BpChar = PG_GETARG_BPCHAR_PP(fcinfo, 1);
    let len1: c_int;
    let len2: c_int;
    let cmp: c_int;

    len1 = bcTruelen(arg1);
    len2 = bcTruelen(arg2);

    cmp = varstr_cmp(
        VARDATA_ANY(arg1),
        len1,
        VARDATA_ANY(arg2),
        len2,
        PG_GET_COLLATION(fcinfo),
    );

    PointerGetDatum(if cmp >= 0 { arg1 } else { arg2 })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bpchar_smaller(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut BpChar = PG_GETARG_BPCHAR_PP(fcinfo, 0);
    let arg2: *mut BpChar = PG_GETARG_BPCHAR_PP(fcinfo, 1);
    let len1: c_int;
    let len2: c_int;
    let cmp: c_int;

    len1 = bcTruelen(arg1);
    len2 = bcTruelen(arg2);

    cmp = varstr_cmp(
        VARDATA_ANY(arg1),
        len1,
        VARDATA_ANY(arg2),
        len2,
        PG_GET_COLLATION(fcinfo),
    );

    PointerGetDatum(if cmp <= 0 { arg1 } else { arg2 })
}

/*
 * bpchar needs a specialized hash function because we want to ignore
 * trailing blanks in comparisons.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashbpchar(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(hashbpchar);
    let key: *mut BpChar = PG_GETARG_BPCHAR_PP_fast(fcinfo, 0);
    let collid: Oid = PG_GET_COLLATION(fcinfo);
    let keydata: *mut c_char;
    let keylen: c_int;
    let mylocale: pg_locale_t;
    let result: Datum;

    if collid == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INDETERMINATE_COLLATION),
            errmsg!("could not determine which collation to use for string hashing"),
            errhint!("Use the COLLATE clause to set the collation explicitly.")
        );
    }

    keydata = VARDATA_ANY(key);
    keylen = bcTruelen(key);

    /* PERF: pg_newlocale_from_collation() in 19.0; see varlena.rs */
    mylocale = pg_newlocale_from_collation_cached(collid);

    if (*mylocale).deterministic {
        result = hash_any(keydata as *const c_uchar, keylen);
    } else {
        let bsize: Size;
        let rsize: Size;
        let buf: *mut c_char;

        bsize = pg_strnxfrm(null_mut(), 0, keydata, keylen as usize, mylocale);
        buf = palloc(bsize.wrapping_add(1)) as *mut c_char;

        rsize = pg_strnxfrm(
            buf,
            bsize.wrapping_add(1),
            keydata,
            keylen as usize,
            mylocale,
        );

        /* the second call may return a smaller value than the first */
        if rsize > bsize {
            elog!(ERROR, "pg_strnxfrm() returned unexpected result");
        }

        /*
         * In principle, there's no reason to include the terminating NUL
         * character in the hash, but it was done before and the behavior must
         * be preserved.
         */
        result = hash_any(buf as *const uint8, rsize.wrapping_add(1) as c_int);

        pfree(buf as *mut c_void);
    }

    /* Avoid leaking memory for toasted inputs */
    PG_FREE_IF_COPY(fcinfo, key, 0);

    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashbpcharextended(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(hashbpcharextended);
    let key: *mut BpChar = PG_GETARG_BPCHAR_PP_fast(fcinfo, 0);
    let collid: Oid = PG_GET_COLLATION(fcinfo);
    let keydata: *mut c_char;
    let keylen: c_int;
    let mylocale: pg_locale_t;
    let result: Datum;

    if collid == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INDETERMINATE_COLLATION),
            errmsg!("could not determine which collation to use for string hashing"),
            errhint!("Use the COLLATE clause to set the collation explicitly.")
        );
    }

    keydata = VARDATA_ANY(key);
    keylen = bcTruelen(key);

    /* PERF: pg_newlocale_from_collation() in 19.0; see varlena.rs */
    mylocale = pg_newlocale_from_collation_cached(collid);

    if (*mylocale).deterministic {
        result = hash_any_extended(
            keydata as *const c_uchar,
            keylen,
            PG_GETARG_INT64(fcinfo, 1) as uint64,
        );
    } else {
        let bsize: Size;
        let rsize: Size;
        let buf: *mut c_char;

        bsize = pg_strnxfrm(null_mut(), 0, keydata, keylen as usize, mylocale);
        buf = palloc(bsize.wrapping_add(1)) as *mut c_char;

        rsize = pg_strnxfrm(
            buf,
            bsize.wrapping_add(1),
            keydata,
            keylen as usize,
            mylocale,
        );

        /* the second call may return a smaller value than the first */
        if rsize > bsize {
            elog!(ERROR, "pg_strnxfrm() returned unexpected result");
        }

        /*
         * In principle, there's no reason to include the terminating NUL
         * character in the hash, but it was done before and the behavior must
         * be preserved.
         */
        result = hash_any_extended(
            buf as *const uint8,
            rsize.wrapping_add(1) as c_int,
            PG_GETARG_INT64(fcinfo, 1) as uint64,
        );

        pfree(buf as *mut c_void);
    }

    PG_FREE_IF_COPY(fcinfo, key, 0);

    result
}

/*
 * The following operators support character-by-character comparison
 * of bpchar datums, to allow building indexes suitable for LIKE clauses.
 * Note that the regular bpchareq/bpcharne comparison operators, and
 * regular support functions 1 and 2 with "C" collation are assumed to be
 * compatible with these!
 */

unsafe fn internal_bpchar_pattern_compare(arg1: *mut BpChar, arg2: *mut BpChar) -> c_int {
    let result: c_int;
    let len1: c_int;
    let len2: c_int;

    len1 = bcTruelen(arg1);
    len2 = bcTruelen(arg2);

    result = memcmp(
        VARDATA_ANY(arg1) as *const c_void,
        VARDATA_ANY(arg2) as *const c_void,
        Min(len1, len2) as usize,
    );
    if result != 0 {
        result
    } else if len1 < len2 {
        -1
    } else if len1 > len2 {
        1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bpchar_pattern_lt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut BpChar = PG_GETARG_BPCHAR_PP(fcinfo, 0);
    let arg2: *mut BpChar = PG_GETARG_BPCHAR_PP(fcinfo, 1);
    let result: c_int;

    result = internal_bpchar_pattern_compare(arg1, arg2);

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(result < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bpchar_pattern_le(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut BpChar = PG_GETARG_BPCHAR_PP(fcinfo, 0);
    let arg2: *mut BpChar = PG_GETARG_BPCHAR_PP(fcinfo, 1);
    let result: c_int;

    result = internal_bpchar_pattern_compare(arg1, arg2);

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(result <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bpchar_pattern_ge(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut BpChar = PG_GETARG_BPCHAR_PP(fcinfo, 0);
    let arg2: *mut BpChar = PG_GETARG_BPCHAR_PP(fcinfo, 1);
    let result: c_int;

    result = internal_bpchar_pattern_compare(arg1, arg2);

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(result >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bpchar_pattern_gt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut BpChar = PG_GETARG_BPCHAR_PP(fcinfo, 0);
    let arg2: *mut BpChar = PG_GETARG_BPCHAR_PP(fcinfo, 1);
    let result: c_int;

    result = internal_bpchar_pattern_compare(arg1, arg2);

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(result > 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btbpchar_pattern_cmp(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut BpChar = PG_GETARG_BPCHAR_PP(fcinfo, 0);
    let arg2: *mut BpChar = PG_GETARG_BPCHAR_PP(fcinfo, 1);
    let result: c_int;

    result = internal_bpchar_pattern_compare(arg1, arg2);

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    Int32GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btbpchar_pattern_sortsupport(fcinfo: FunctionCallInfo) -> Datum {
    let ssup: SortSupport = PG_GETARG_POINTER(fcinfo, 0) as SortSupport;
    let oldcontext: MemoryContext;

    oldcontext = MemoryContextSwitchTo((*ssup).ssup_cxt);

    /* Use generic string SortSupport, forcing "C" collation */
    varstr_sortsupport(ssup, BPCHAROID as Oid, C_COLLATION_OID as Oid);

    MemoryContextSwitchTo(oldcontext);

    /* PG_RETURN_VOID() */
    0 as Datum
}
