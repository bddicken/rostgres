/*-------------------------------------------------------------------------
 *
 * varlena.rs
 *	  Functions for the variable-length built-in types.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/varlena.rs
 *
 * Ported from varlena.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_uint, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{
    INT_MIN, isxdigit, memchr, memcmp, memcpy, memmove, memset, strchr, strcmp, strlen, strncmp,
    strncpy,
};
use pg_sys::*;

use crate::levenshtein::MAX_LEVENSHTEIN_STRLEN;

pg_check_decl!(cstring_to_text(_));
pg_check_decl!(cstring_to_text_with_len(_, _));
pg_check_decl!(text_to_cstring(_));
pg_check_decl!(text_to_cstring_buffer(_, _, _));
pg_check_decl!(textin(_));
pg_check_decl!(textout(_));
pg_check_decl!(textrecv(_));
pg_check_decl!(textsend(_));
pg_check_decl!(unknownin(_));
pg_check_decl!(unknownout(_));
pg_check_decl!(unknownrecv(_));
pg_check_decl!(unknownsend(_));
pg_check_decl!(textlen(_));
pg_check_decl!(textoctetlen(_));
pg_check_decl!(textcat(_));
pg_check_decl!(text_substr(_));
pg_check_decl!(text_substr_no_len(_));
pg_check_decl!(textoverlay(_));
pg_check_decl!(textoverlay_no_len(_));
pg_check_decl!(textpos(_));
pg_check_decl!(varstr_cmp(_, _, _, _, _));
pg_check_decl!(texteq(_));
pg_check_decl!(textne(_));
pg_check_decl!(text_lt(_));
pg_check_decl!(text_le(_));
pg_check_decl!(text_gt(_));
pg_check_decl!(text_ge(_));
pg_check_decl!(text_starts_with(_));
pg_check_decl!(bttextcmp(_));
pg_check_decl!(bttextsortsupport(_));
pg_check_decl!(varstr_sortsupport(_, _, _));
pg_check_decl!(btvarstrequalimage(_));
pg_check_decl!(text_larger(_));
pg_check_decl!(text_smaller(_));
pg_check_decl!(nameeqtext(_));
pg_check_decl!(texteqname(_));
pg_check_decl!(namenetext(_));
pg_check_decl!(textnename(_));
pg_check_decl!(btnametextcmp(_));
pg_check_decl!(bttextnamecmp(_));
pg_check_decl!(namelttext(_));
pg_check_decl!(nameletext(_));
pg_check_decl!(namegttext(_));
pg_check_decl!(namegetext(_));
pg_check_decl!(textltname(_));
pg_check_decl!(textlename(_));
pg_check_decl!(textgtname(_));
pg_check_decl!(textgename(_));
pg_check_decl!(text_pattern_lt(_));
pg_check_decl!(text_pattern_le(_));
pg_check_decl!(text_pattern_ge(_));
pg_check_decl!(text_pattern_gt(_));
pg_check_decl!(bttext_pattern_cmp(_));
pg_check_decl!(bttext_pattern_sortsupport(_));
pg_check_decl!(text_name(_));
pg_check_decl!(name_text(_));
pg_check_decl!(textToQualifiedNameList(_));
pg_check_decl!(scan_quoted_identifier(_, _));
pg_check_decl!(scan_identifier(_, _, _, _));
pg_check_decl!(SplitIdentifierString(_, _, _));
pg_check_decl!(SplitDirectoriesString(_, _, _));
pg_check_decl!(SplitGUCList(_, _, _));
pg_check_decl!(replace_text(_));
pg_check_decl!(replace_text_regexp(_, _, _, _, _, _, _));
pg_check_decl!(split_part(_));
pg_check_decl!(text_to_array(_));
pg_check_decl!(text_to_array_null(_));
pg_check_decl!(text_to_table(_));
pg_check_decl!(text_to_table_null(_));
pg_check_decl!(array_to_text(_));
pg_check_decl!(array_to_text_null(_));
pg_check_decl!(to_bin32(_));
pg_check_decl!(to_bin64(_));
pg_check_decl!(to_oct32(_));
pg_check_decl!(to_oct64(_));
pg_check_decl!(to_hex32(_));
pg_check_decl!(to_hex64(_));
pg_check_decl!(pg_column_size(_));
pg_check_decl!(pg_column_compression(_));
pg_check_decl!(pg_column_toast_chunk_id(_));
pg_check_decl!(string_agg_transfn(_));
pg_check_decl!(string_agg_combine(_));
pg_check_decl!(string_agg_serialize(_));
pg_check_decl!(string_agg_deserialize(_));
pg_check_decl!(string_agg_finalfn(_));
pg_check_decl!(text_concat(_));
pg_check_decl!(text_concat_ws(_));
pg_check_decl!(text_left(_));
pg_check_decl!(text_right(_));
pg_check_decl!(text_reverse(_));
pg_check_decl!(text_format(_));
pg_check_decl!(text_format_nv(_));
pg_check_decl!(initClosestMatch(_, _, _));
pg_check_decl!(updateClosestMatch(_, _));
pg_check_decl!(getClosestMatch(_));
pg_check_decl!(unicode_version(_));
pg_check_decl!(icu_unicode_version(_));
pg_check_decl!(unicode_assigned(_));
pg_check_decl!(unicode_normalize_func(_));
pg_check_decl!(unicode_is_normalized(_));
pg_check_decl!(unistr(_));

type VarString = varlena;

/*
 * State for text_position_* functions.
 */
#[repr(C)]
struct TextPositionState {
    locale: pg_locale_t,             /* collation used for substring matching */
    is_multibyte_char_in_char: bool, /* need to check char boundaries? */
    greedy: bool,                    /* find longest possible substring? */

    str1: *mut c_char, /* haystack string */
    str2: *mut c_char, /* needle string */
    len1: c_int,       /* string lengths in bytes */
    len2: c_int,

    /* Skip table for Boyer-Moore-Horspool search algorithm: */
    skiptablemask: c_int,    /* mask for ANDing with skiptable subscripts */
    skiptable: [c_int; 256], /* skip distance for given mismatched char */

    /*
     * Note that with nondeterministic collations, the length of the last
     * match is not necessarily equal to the length of the "needle" passed in.
     */
    last_match: *mut c_char,   /* pointer to last match in 'str1' */
    last_match_len: c_int,     /* length of last match */
    last_match_len_tmp: c_int, /* same but for internal use */

    /*
     * Sometimes we need to convert the byte position of a match to a
     * character position.  These store the last position that was converted,
     * so that on the next call, we can continue from that point, rather than
     * count characters from the very beginning.
     */
    refpoint: *mut c_char, /* pointer within original haystack string */
    refpos: c_int,         /* 0-based character offset of the same point */
}

#[repr(C)]
struct VarStringSortSupport {
    buf1: *mut c_char,    /* 1st string, or abbreviation original string
                           * buf */
    buf2: *mut c_char,    /* 2nd string, or abbreviation strxfrm() buf */
    buflen1: c_int,       /* Allocated length of buf1 */
    buflen2: c_int,       /* Allocated length of buf2 */
    last_len1: c_int,     /* Length of last buf1 string/strxfrm() input */
    last_len2: c_int,     /* Length of last buf2 string/strxfrm() blob */
    last_returned: c_int, /* Last comparison result (cache) */
    cache_blob: bool,     /* Does buf2 contain strxfrm() blob, etc? */
    collate_c: bool,
    typid: Oid,                  /* Actual datatype (text/bpchar/name) */
    abbr_card: hyperLogLogState, /* Abbreviated key cardinality state */
    full_card: hyperLogLogState, /* Full key cardinality state */
    prop_card: f64,              /* Required cardinality proportion */
    locale: pg_locale_t,
}

/*
 * Output data for split_text(): we output either to an array or a table.
 * tupstore and tupdesc must be set up in advance to output to a table.
 */
#[repr(C)]
struct SplitTextOutputData {
    astate: *mut ArrayBuildState,
    tupstore: *mut Tuplestorestate,
    tupdesc: TupleDesc,
    /* PERF: set by split_text_direct_array(), see there; 0 if not used */
    direct: Datum,
}

/*
 * This should be large enough that most strings will fit, but small enough
 * that we feel comfortable putting it on the stack
 */
const TEXTBUFLEN: c_int = 1024;

/* `#define DatumGetVarStringP(X) ((VarString *) PG_DETOAST_DATUM(X))` */
#[allow(dead_code)] /* unused in varlena.c too */
#[inline(always)]
unsafe fn DatumGetVarStringP(X: Datum) -> *mut VarString {
    PG_DETOAST_DATUM(X) as *mut VarString
}

/* `#define DatumGetVarStringPP(X) ((VarString *) PG_DETOAST_DATUM_PACKED(X))` */
#[inline(always)]
unsafe fn DatumGetVarStringPP(X: Datum) -> *mut VarString {
    PG_DETOAST_DATUM_PACKED(X) as *mut VarString
}

/*
 * PERF: inline forms of DatumGetTextPP() and toast_raw_datum_size() for the
 * hot string functions of this crate.  19.0 calls pg_detoast_datum_packed()
 * (fmgr.c), which returns its argument as is unless it is compressed or
 * external; and toast_raw_datum_size() (detoast.c), which for a value that
 * is neither returns VARSIZE_SHORT() - VARHDRSZ_SHORT + VARHDRSZ for a
 * short header and VARSIZE() otherwise.  Those cases are done here without
 * the call; any other value goes to the same function as before.
 */
#[inline(always)]
pub(crate) unsafe fn DatumGetTextPP_fast(X: Datum) -> *mut text {
    let p: *mut varlena = DatumGetPointer(X) as *mut varlena;

    if VARATT_IS_COMPRESSED(p) || VARATT_IS_EXTERNAL(p) {
        DatumGetTextPP(X)
    } else {
        p as *mut text
    }
}

#[inline(always)]
pub(crate) unsafe fn PG_GETARG_TEXT_PP_fast(fcinfo: FunctionCallInfo, n: usize) -> *mut text {
    DatumGetTextPP_fast(PG_GETARG_DATUM(fcinfo, n))
}

/*
 * PERF: a one-entry cache in front of pg_newlocale_from_collation(), for
 * the per-row string functions.  pg_newlocale_from_collation() returns, for
 * a given valid collation OID, the same pointer every time it returns at
 * all: default_locale (set once, by init_database_collation()), &c_locale,
 * or the locale of the CollationCache entry, which lives in
 * TopMemoryContext and is never removed or replaced (pg_locale.c).  A call
 * that raises an error stores nothing here, so it is repeated next time as
 * in 19.0.  Backends are single-threaded.
 */
static mut cached_locale_collid: Oid = InvalidOid;
static mut cached_locale: pg_locale_t = null_mut();

#[inline(always)]
pub(crate) unsafe fn pg_newlocale_from_collation_cached(collid: Oid) -> pg_locale_t {
    if collid == cached_locale_collid && OidIsValid(collid) {
        return cached_locale;
    }

    let locale: pg_locale_t = pg_newlocale_from_collation(collid);

    cached_locale_collid = collid;
    cached_locale = locale;
    locale
}

/*
 * PERF: memcmp(a, b, n) == 0, inline for short strings (as in texteq() on
 * hash keys), which cost less compared here than through a call: eight
 * bytes at a time, then the rest one by one; equal iff every byte is equal.
 * Longer strings go to memcmp().
 */
#[inline(always)]
unsafe fn bytes_equal(a: *const c_char, b: *const c_char, n: usize) -> bool {
    let mut i: usize = 0;

    if n > 32 {
        return memcmp(a as *const c_void, b as *const c_void, n) == 0;
    }

    while n - i >= 8 {
        let x: u64 = (a.add(i) as *const u64).read_unaligned();
        let y: u64 = (b.add(i) as *const u64).read_unaligned();

        if x != y {
            return false;
        }
        i += 8;
    }
    while i < n {
        if *a.add(i) != *b.add(i) {
            return false;
        }
        i += 1;
    }
    true
}

/*
 * PERF: memcpy(dst, src, n) for buffers that do not overlap, inline when n
 * is at most 32 (the short strings of substr(), split_part() and the like,
 * where the call costs more than the copy); see pg_sys's memcpy_small().
 * Longer copies go to memcpy().
 */
#[inline(always)]
unsafe fn copy_bytes(dst: *mut c_char, src: *const c_char, n: usize) {
    memcpy_small(dst as *mut c_void, src as *const c_void, n);
}

/*
 * PERF: pg_detoast_datum_packed() without the call when the datum is a
 * plain 4-byte or short-header varlena, which it returns unchanged (fmgr.c
 * detoasts only a compressed or external datum).
 */
#[inline(always)]
unsafe fn detoast_packed_fast(datum: *mut varlena) -> *mut varlena {
    if VARATT_IS_COMPRESSED(datum) || VARATT_IS_EXTERNAL(datum) {
        pg_detoast_datum_packed(datum)
    } else {
        datum
    }
}

#[inline(always)]
unsafe fn toast_raw_datum_size_fast(X: Datum) -> Size {
    let p: *mut varlena = DatumGetPointer(X) as *mut varlena;

    if VARATT_IS_COMPRESSED(p) || VARATT_IS_EXTERNAL(p) {
        toast_raw_datum_size(X)
    } else if VARATT_IS_SHORT(p) {
        VARSIZE_SHORT(p)
            .wrapping_sub(VARHDRSZ_SHORT)
            .wrapping_add(VARHDRSZ as Size)
    } else {
        VARSIZE(p)
    }
}

/*
 * The C forward-declares its static functions here (varstrfastcmp_c through
 * text_format_append_string); Rust needs no forward declarations.
 */

/*****************************************************************************
 *	 CONVERSION ROUTINES EXPORTED FOR USE BY C CODE							 *
 *****************************************************************************/

/*
 * cstring_to_text
 *
 * Create a text value from a null-terminated C string.
 *
 * The new text value is freshly palloc'd with a full-size VARHDR.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cstring_to_text(s: *const c_char) -> *mut text {
    cstring_to_text_with_len(s, strlen(s) as c_int)
}

/*
 * cstring_to_text_with_len
 *
 * Same as cstring_to_text except the caller specifies the string length;
 * the string need not be null_terminated.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cstring_to_text_with_len(s: *const c_char, len: c_int) -> *mut text {
    let result: *mut text = palloc(len.wrapping_add(VARHDRSZ) as Size) as *mut text;

    SET_VARSIZE(result, len.wrapping_add(VARHDRSZ) as Size);
    /* PERF: memcpy() in 19.0; see copy_bytes() */
    copy_bytes(VARDATA(result), s, len as usize);

    result
}

/*
 * text_to_cstring
 *
 * Create a palloc'd, null-terminated C string from a text value.
 *
 * We support being passed a compressed or toasted text value.
 * This is a bit bogus since such values shouldn't really be referred to as
 * "text *", but it seems useful for robustness.  If we didn't handle that
 * case here, we'd need another routine that did, anyway.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_to_cstring(t: *const text) -> *mut c_char {
    /* must cast away the const, unfortunately */
    /* PERF: pg_detoast_datum_packed() in 19.0; see detoast_packed_fast() */
    let tunpacked: *mut text = detoast_packed_fast(t as *mut text);
    let len: c_int = VARSIZE_ANY_EXHDR(tunpacked) as c_int;
    let result: *mut c_char;

    result = palloc(len.wrapping_add(1) as Size) as *mut c_char;
    /* PERF: memcpy() in 19.0; see pg_sys's memcpy_small() */
    memcpy_small(
        result as *mut c_void,
        VARDATA_ANY(tunpacked) as *const c_void,
        len as usize,
    );
    *result.offset(len as isize) = b'\0' as c_char;

    if !core::ptr::eq(tunpacked, t) {
        pfree(tunpacked as *mut c_void);
    }

    result
}

/*
 * text_to_cstring_buffer
 *
 * Copy a text value into a caller-supplied buffer of size dst_len.
 *
 * The text string is truncated if necessary to fit.  The result is
 * guaranteed null-terminated (unless dst_len == 0).
 *
 * We support being passed a compressed or toasted text value.
 * This is a bit bogus since such values shouldn't really be referred to as
 * "text *", but it seems useful for robustness.  If we didn't handle that
 * case here, we'd need another routine that did, anyway.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_to_cstring_buffer(
    src: *const text,
    dst: *mut c_char,
    mut dst_len: usize,
) {
    /* must cast away the const, unfortunately */
    /* PERF: pg_detoast_datum_packed() in 19.0; see detoast_packed_fast() */
    let srcunpacked: *mut text = detoast_packed_fast(src as *mut text);
    let src_len: usize = VARSIZE_ANY_EXHDR(srcunpacked);

    if dst_len > 0 {
        dst_len -= 1;
        if dst_len >= src_len {
            dst_len = src_len;
        } else {
            /* ensure truncation is encoding-safe */
            dst_len =
                pg_mbcliplen(VARDATA_ANY(srcunpacked), src_len as c_int, dst_len as c_int) as usize;
        }
        /* PERF: memcpy() in 19.0; see pg_sys's memcpy_small() */
        memcpy_small(
            dst as *mut c_void,
            VARDATA_ANY(srcunpacked) as *const c_void,
            dst_len,
        );
        *dst.add(dst_len) = b'\0' as c_char;
    }

    if !core::ptr::eq(srcunpacked, src) {
        pfree(srcunpacked as *mut c_void);
    }
}

/*****************************************************************************
 *	 USER I/O ROUTINES														 *
 *****************************************************************************/

/*
 *		textin			- converts cstring to internal representation
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn textin(fcinfo: FunctionCallInfo) -> Datum {
    let inputText: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);

    PointerGetDatum(cstring_to_text(inputText))
}

/*
 *		textout			- converts internal representation to cstring
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn textout(fcinfo: FunctionCallInfo) -> Datum {
    let txt: Datum = PG_GETARG_DATUM(fcinfo, 0);

    CStringGetDatum(TextDatumGetCString(txt))
}

/*
 *		textrecv			- converts external binary format to text
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn textrecv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let result: *mut text;
    let str: *mut c_char;
    let mut nbytes: c_int = 0;

    str = pq_getmsgtext(buf, (*buf).len.wrapping_sub((*buf).cursor), &raw mut nbytes);

    result = cstring_to_text_with_len(str, nbytes);
    pfree(str as *mut c_void);
    PointerGetDatum(result)
}

/*
 *		textsend			- converts text to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn textsend(fcinfo: FunctionCallInfo) -> Datum {
    let t: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendtext(
        buf.as_mut_ptr(),
        VARDATA_ANY(t),
        VARSIZE_ANY_EXHDR(t) as c_int,
    );
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*
 *		unknownin			- converts cstring to internal representation
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn unknownin(fcinfo: FunctionCallInfo) -> Datum {
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);

    /* representation is same as cstring */
    CStringGetDatum(pstrdup(str))
}

/*
 *		unknownout			- converts internal representation to cstring
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn unknownout(fcinfo: FunctionCallInfo) -> Datum {
    /* representation is same as cstring */
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);

    CStringGetDatum(pstrdup(str))
}

/*
 *		unknownrecv			- converts external binary format to unknown
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn unknownrecv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let str: *mut c_char;
    let mut nbytes: c_int = 0;

    str = pq_getmsgtext(buf, (*buf).len.wrapping_sub((*buf).cursor), &raw mut nbytes);
    /* representation is same as cstring */
    CStringGetDatum(str)
}

/*
 *		unknownsend			- converts unknown to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn unknownsend(fcinfo: FunctionCallInfo) -> Datum {
    /* representation is same as cstring */
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendtext(buf.as_mut_ptr(), str, strlen(str) as c_int);
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/* ========== PUBLIC ROUTINES ========== */

/*
 * textlen -
 *	  returns the logical length of a text*
 *	   (which is less than the VARSIZE of the text*)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn textlen(fcinfo: FunctionCallInfo) -> Datum {
    let str: Datum = PG_GETARG_DATUM(fcinfo, 0);

    /* try to avoid decompressing argument */
    Int32GetDatum(text_length(str))
}

/*
 * text_length -
 *	Does the real work for textlen()
 *
 *	This is broken out so it can be called directly by other string processing
 *	functions.  Note that the argument is passed as a Datum, to indicate that
 *	it may still be in compressed form.  We can avoid decompressing it at all
 *	in some cases.
 */
unsafe fn text_length(str: Datum) -> int32 {
    /* fastpath when max encoding length is one */
    if pg_database_encoding_max_length() == 1 {
        toast_raw_datum_size_fast(str).wrapping_sub(VARHDRSZ as Size) as int32
    } else {
        let t: *mut text = DatumGetTextPP_fast(str);

        pg_mbstrlen_with_len(VARDATA_ANY(t), VARSIZE_ANY_EXHDR(t) as c_int)
    }
}

/*
 * textoctetlen -
 *	  returns the physical length of a text*
 *	   (which is less than the VARSIZE of the text*)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn textoctetlen(fcinfo: FunctionCallInfo) -> Datum {
    let str: Datum = PG_GETARG_DATUM(fcinfo, 0);

    /* We need not detoast the input at all */
    Int32GetDatum(toast_raw_datum_size(str).wrapping_sub(VARHDRSZ as Size) as int32)
}

/*
 * textcat -
 *	  takes two text* and returns a text* that is the concatenation of
 *	  the two.
 *
 * Rewritten by Sapa, sapa@hq.icb.chel.su. 8-Jul-96.
 * Updated by Thomas, Thomas.Lockhart@jpl.nasa.gov 1997-07-10.
 * Allocate space for output in all cases.
 * XXX - thomas 1997-07-10
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn textcat(fcinfo: FunctionCallInfo) -> Datum {
    let t1: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 0);
    let t2: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 1);

    PointerGetDatum(text_catenate(t1, t2))
}

/*
 * text_catenate
 *	Guts of textcat(), broken out so it can be used by other functions
 *
 * Arguments can be in short-header form, but not compressed or out-of-line
 */
unsafe fn text_catenate(t1: *mut text, t2: *mut text) -> *mut text {
    let result: *mut text;
    let mut len1: c_int;
    let mut len2: c_int;
    let len: c_int;
    let ptr: *mut c_char;

    len1 = VARSIZE_ANY_EXHDR(t1) as c_int;
    len2 = VARSIZE_ANY_EXHDR(t2) as c_int;

    /* paranoia ... probably should throw error instead? */
    if len1 < 0 {
        len1 = 0;
    }
    if len2 < 0 {
        len2 = 0;
    }

    len = len1.wrapping_add(len2).wrapping_add(VARHDRSZ);
    result = palloc(len as Size) as *mut text;

    /* Set size of result string... */
    SET_VARSIZE(result, len as Size);

    /* Fill data field of result string... */
    ptr = VARDATA(result);
    /* PERF: memcpy() in 19.0 (twice); see pg_sys's memcpy_small() */
    if len1 > 0 {
        memcpy_small(
            ptr as *mut c_void,
            VARDATA_ANY(t1) as *const c_void,
            len1 as usize,
        );
    }
    if len2 > 0 {
        memcpy_small(
            ptr.offset(len1 as isize) as *mut c_void,
            VARDATA_ANY(t2) as *const c_void,
            len2 as usize,
        );
    }

    result
}

/*
 * charlen_to_bytelen()
 *	Compute the number of bytes occupied by n characters starting at *p
 *
 * The caller shall ensure there are n complete characters.  Callers achieve
 * this by deriving "n" from regmatch_t findings from searching a wchar array.
 * pg_mb2wchar_with_len() skips any trailing incomplete character, so regex
 * matches will end no later than the last complete character.  (The string
 * need not be null-terminated.)
 */
unsafe fn charlen_to_bytelen(p: *const c_char, mut n: c_int) -> c_int {
    if pg_database_encoding_max_length() == 1 {
        /* Optimization for single-byte encodings */
        n
    } else {
        let mut s: *const c_char;

        s = p;
        while n > 0 {
            /*
             * PERF: 19.0 calls pg_mblen_unbounded() for every character.  It
             * returns 1 for any byte below 0x80 in every encoding
             * (pg_wchar.rs, pg_ascii_nonzero_prefix_len), so step over such
             * a byte without the call.
             */
            if (*s as u8) < 0x80 {
                s = s.add(1);
                n -= 1;
                continue;
            }
            s = s.offset(pg_mblen_unbounded(s) as isize); /* caller verified encoding */
            n -= 1;
        }

        s.offset_from(p) as c_int
    }
}

/*
 * text_substr()
 * Return a substring starting at the specified position.
 * - thomas 1997-12-31
 *
 * Input:
 *	- string
 *	- starting position (is one-based)
 *	- string length
 *
 * If the starting position is zero or less, then return from the start of the string
 *	adjusting the length to be consistent with the "negative start" per SQL.
 * If the length is less than zero, return the remaining string.
 *
 * Added multibyte support.
 * - Tatsuo Ishii 1998-4-21
 * Changed behavior if starting position is less than one to conform to SQL behavior.
 * Formerly returned the entire string; now returns a portion.
 * - Thomas Lockhart 1998-12-10
 * Now uses faster TOAST-slicing interface
 * - John Gray 2002-02-22
 * Remove "#ifdef MULTIBYTE" and test for encoding_max_length instead. Change
 * behaviors conflicting with SQL to meet SQL (if E = S + L < S throw
 * error; if E < 1, return '', not entire string). Fixed MB related bug when
 * S > LC and < LC + 4 sometimes garbage characters are returned.
 * - Joe Conway 2002-08-10
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_substr(fcinfo: FunctionCallInfo) -> Datum {
    PointerGetDatum(text_substring(
        PG_GETARG_DATUM(fcinfo, 0),
        PG_GETARG_INT32(fcinfo, 1),
        PG_GETARG_INT32(fcinfo, 2),
        false,
    ))
}

/*
 * text_substr_no_len -
 *	  Wrapper to avoid opr_sanity failure due to
 *	  one function accepting a different number of args.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_substr_no_len(fcinfo: FunctionCallInfo) -> Datum {
    PointerGetDatum(text_substring(
        PG_GETARG_DATUM(fcinfo, 0),
        PG_GETARG_INT32(fcinfo, 1),
        -1,
        true,
    ))
}

/*
 * text_substring -
 *	Does the real work for text_substr() and text_substr_no_len()
 *
 *	This is broken out so it can be called directly by other string processing
 *	functions.  Note that the argument is passed as a Datum, to indicate that
 *	it may still be in compressed/toasted form.  We can avoid detoasting all
 *	of it in some cases.
 *
 *	The result is always a freshly palloc'd datum.
 */
unsafe fn text_substring(
    str: Datum,
    start: int32,
    length: int32,
    length_not_specified: bool,
) -> *mut text {
    pg_func!(text_substring);
    let eml: int32 = pg_database_encoding_max_length();
    let S: int32 = start; /* start position */
    let S1: int32; /* adjusted start position */
    let L1: int32; /* adjusted substring length */
    let mut E: int32 = 0; /* end position, exclusive */

    /*
     * SQL99 says S can be zero or negative (which we don't document), but we
     * still must fetch from the start of the string.
     * https://www.postgresql.org/message-id/170905442373.643.11536838320909376197%40wrigleys.postgresql.org
     */
    S1 = Max(S, 1);

    /* life is easy if the encoding max length is 1 */
    if eml == 1 {
        if length_not_specified {
            /* special case - get length to end of
             * string */
            L1 = -1;
        } else if length < 0 {
            /* SQL99 says to throw an error for E < S, i.e., negative length */
            ereport!(
                ERROR,
                errcode(ERRCODE_SUBSTRING_ERROR),
                errmsg!("negative substring length not allowed")
            );
            /* L1 = -1;			silence stupider compilers */
        } else if pg_add_s32_overflow(S, length, &raw mut E) {
            /*
             * L could be large enough for S + L to overflow, in which case
             * the substring must run to end of string.
             */
            L1 = -1;
        } else {
            /*
             * A zero or negative value for the end position can happen if the
             * start was negative or one. SQL99 says to return a zero-length
             * string.
             */
            if E < 1 {
                return cstring_to_text(c"".as_ptr());
            }

            L1 = E.wrapping_sub(S1);
        }

        /*
         * If the start position is past the end of the string, SQL99 says to
         * return a zero-length string -- DatumGetTextPSlice() will do that
         * for us.  We need only convert S1 to zero-based starting position.
         */
        DatumGetTextPSlice(str, S1 - 1, L1)
    } else if eml > 1 {
        /*
         * When encoding max length is > 1, we can't get LC without
         * detoasting, so we'll grab a conservatively large slice now and go
         * back later to do the right thing
         */
        let slice_start: int32;
        let mut slice_size: int32 = 0;
        let slice_strlen: int32;
        let slice_len: int32;
        let slice: *mut text;
        let E1: int32;
        let mut p: *mut c_char;
        let s: *mut c_char;
        let ret: *mut text;

        /*
         * We need to start at position zero because there is no way to know
         * in advance which byte offset corresponds to the supplied start
         * position.
         */
        slice_start = 0;

        if length_not_specified {
            /* special case - get length to end of
             * string */
            L1 = -1;
            slice_size = L1;
            E = slice_size;
        } else if length < 0 {
            /* SQL99 says to throw an error for E < S, i.e., negative length */
            ereport!(
                ERROR,
                errcode(ERRCODE_SUBSTRING_ERROR),
                errmsg!("negative substring length not allowed")
            );
            /* E = slice_size = L1 = -1;	silence stupider compilers */
        } else if pg_add_s32_overflow(S, length, &raw mut E) {
            /*
             * L could be large enough for S + L to overflow, in which case
             * the substring must run to end of string.
             */
            L1 = -1;
            slice_size = L1;
        } else {
            /*
             * Ending at position 1, exclusive, obviously yields an empty
             * string.  A zero or negative value can happen if the start was
             * negative or one. SQL99 says to return a zero-length string.
             */
            if E <= 1 {
                return cstring_to_text(c"".as_ptr());
            }

            /*
             * if E is past the end of the string, the tuple toaster will
             * truncate the length for us
             */
            L1 = E.wrapping_sub(S1);

            /*
             * Total slice size in bytes can't be any longer than the
             * inclusive end position times the encoding max length.  If that
             * overflows, we can just use -1.
             */
            if pg_mul_s32_overflow(E - 1, eml, &raw mut slice_size) {
                slice_size = -1;
            }
        }

        /*
         * If we're working with an untoasted source, no need to do an extra
         * copying step.
         */
        if VARATT_IS_COMPRESSED(DatumGetPointer(str)) || VARATT_IS_EXTERNAL(DatumGetPointer(str)) {
            slice = DatumGetTextPSlice(str, slice_start, slice_size);
        } else {
            slice = DatumGetPointer(str) as *mut text;
        }

        /* see if we got back an empty string */
        slice_len = VARSIZE_ANY_EXHDR(slice) as int32;
        if slice_len == 0 {
            if slice != DatumGetPointer(str) as *mut text {
                pfree(slice as *mut c_void);
            }
            return cstring_to_text(c"".as_ptr());
        }

        /*
         * Now we can get the actual length of the slice in MB characters,
         * stopping at the end of the substring.  Continuing beyond the
         * substring end could find an incomplete character attributable
         * solely to DatumGetTextPSlice() chopping in the middle of a
         * character, and it would be superfluous work at best.
         */
        slice_strlen = if slice_size == -1 {
            pg_mbstrlen_with_len(VARDATA_ANY(slice), slice_len)
        } else {
            pg_mbcharcliplen_chars(VARDATA_ANY(slice), slice_len, E - 1)
        };

        /*
         * Check that the start position wasn't > slice_strlen. If so, SQL99
         * says to return a zero-length string.
         */
        if S1 > slice_strlen {
            if slice != DatumGetPointer(str) as *mut text {
                pfree(slice as *mut c_void);
            }
            return cstring_to_text(c"".as_ptr());
        }

        /*
         * Adjust L1 and E1 now that we know the slice string length. Again
         * remember that S1 is one based, and slice_start is zero based.
         */
        if L1 > -1 {
            E1 = Min(
                S1.wrapping_add(L1),
                slice_start.wrapping_add(1).wrapping_add(slice_strlen),
            );
        } else {
            E1 = slice_start.wrapping_add(1).wrapping_add(slice_strlen);
        }

        /*
         * Find the start position in the slice; remember S1 is not zero based
         */
        /*
         * PERF: 19.0 has two loops here, "for (i = 0; i < S1 - 1; i++)" and
         * "for (i = S1; i < E1; i++)", each doing p += pg_mblen_unbounded(p).
         * skip_chars_unbounded() does the same steps, taking runs of bytes
         * below 0x80 within the slice in one go (see there).
         */
        let slice_end: *const c_char = VARDATA_ANY(slice).offset(slice_len as isize);

        p = VARDATA_ANY(slice);
        p = skip_chars_unbounded(p, slice_end, S1 as i64 - 1);

        /* hang onto a pointer to our start position */
        s = p;

        /*
         * Count the actual bytes used by the substring of the requested
         * length.
         */
        p = skip_chars_unbounded(p, slice_end, E1 as i64 - S1 as i64);

        ret = palloc((VARHDRSZ as isize).wrapping_add(p.offset_from(s)) as Size) as *mut text;
        SET_VARSIZE(
            ret,
            (VARHDRSZ as isize).wrapping_add(p.offset_from(s)) as Size,
        );
        /* PERF: memcpy() in 19.0; see copy_bytes() */
        copy_bytes(VARDATA(ret), s, p.offset_from(s) as usize);

        if slice != DatumGetPointer(str) as *mut text {
            pfree(slice as *mut c_void);
        }

        ret
    } else {
        elog!(ERROR, "invalid backend encoding: encoding max length < 1");
    }

    /* not reached: suppress compiler warning */
}

/*
 * PERF: no counterpart in 19.0.  Advance p by n characters (none if n <= 0)
 * as n calls of p += pg_mblen_unbounded(p) would.  pg_mblen_unbounded()
 * returns 1 for every byte below 0x80 in every encoding (pg_wchar.rs,
 * pg_ascii_nonzero_prefix_len), so a run of such bytes is consumed in one
 * step, up to n of them; only bytes before end are read that way, and
 * anything else goes through pg_mblen_unbounded() as before.
 */
#[inline(always)]
unsafe fn skip_chars_unbounded(mut p: *mut c_char, end: *const c_char, mut n: i64) -> *mut c_char {
    while n > 0 {
        if (p as *const c_char) < end && (*p as u8) < 0x80 {
            let avail: usize = end.offset_from(p) as usize;
            let k: usize = pg_ascii_prefix_len(p, Min(avail as u64, n as u64) as usize);

            p = p.add(k);
            n -= k as i64;
            continue;
        }
        p = p.offset(pg_mblen_unbounded(p) as isize);
        n -= 1;
    }
    p
}

/*
 * pg_mbcharcliplen_chars -
 *	Mirror pg_mbcharcliplen(), except return value unit is chars, not bytes.
 *
 *	This mirrors all the dubious historical behavior, so it's static to
 *	discourage proliferation.  The assertions are specific to the one caller.
 */
unsafe fn pg_mbcharcliplen_chars(mut mbstr: *const c_char, mut len: c_int, limit: c_int) -> c_int {
    let mut nch: c_int = 0;
    let mut l: c_int;

    Assert!(len > 0);
    Assert!(limit > 0);
    Assert!(pg_database_encoding_max_length() > 1);

    while len > 0 && *mbstr != 0 {
        /*
         * PERF: 19.0 calls pg_mblen_with_len() for every character.  A run
         * of n bytes in 0x01..0x7F is n one-byte characters in every
         * encoding (pg_wchar.rs, pg_ascii_nonzero_prefix_len), none of
         * which can raise an error.  One at a time, the loop below would
         * count them and stop when nch reaches limit: so if nch < limit
         * <= nch + n, nch becomes limit, else nch + n.
         */
        if (*mbstr as u8) < 0x80 {
            let n: c_int = pg_ascii_nonzero_prefix_len(mbstr, len as usize) as c_int;

            if nch < limit && n as i64 >= limit as i64 - nch as i64 {
                nch = limit;
                break;
            }
            nch += n;
            len -= n;
            mbstr = mbstr.offset(n as isize);
            continue;
        }

        l = pg_mblen_with_len(mbstr, len);
        nch += 1;
        if nch == limit {
            break;
        }
        len -= l;
        mbstr = mbstr.offset(l as isize);
    }
    nch
}

/*
 * textoverlay
 *	Replace specified substring of first string with second
 *
 * The SQL standard defines OVERLAY() in terms of substring and concatenation.
 * This code is a direct implementation of what the standard says.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn textoverlay(fcinfo: FunctionCallInfo) -> Datum {
    let t1: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let t2: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let sp: c_int = PG_GETARG_INT32(fcinfo, 2); /* substring start position */
    let sl: c_int = PG_GETARG_INT32(fcinfo, 3); /* substring length */

    PointerGetDatum(text_overlay(t1, t2, sp, sl))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn textoverlay_no_len(fcinfo: FunctionCallInfo) -> Datum {
    let t1: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let t2: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let sp: c_int = PG_GETARG_INT32(fcinfo, 2); /* substring start position */
    let sl: c_int;

    sl = text_length(PointerGetDatum(t2)); /* defaults to length(t2) */
    PointerGetDatum(text_overlay(t1, t2, sp, sl))
}

unsafe fn text_overlay(t1: *mut text, t2: *mut text, sp: c_int, sl: c_int) -> *mut text {
    pg_func!(text_overlay);
    let mut result: *mut text;
    let s1: *mut text;
    let s2: *mut text;
    let mut sp_pl_sl: c_int = 0;

    /*
     * Check for possible integer-overflow cases.  For negative sp, throw a
     * "substring length" error because that's what should be expected
     * according to the spec's definition of OVERLAY().
     */
    if sp <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_SUBSTRING_ERROR),
            errmsg!("negative substring length not allowed")
        );
    }
    if pg_add_s32_overflow(sp, sl, &raw mut sp_pl_sl) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("integer out of range")
        );
    }

    s1 = text_substring(PointerGetDatum(t1), 1, sp - 1, false);
    s2 = text_substring(PointerGetDatum(t1), sp_pl_sl, -1, true);
    result = text_catenate(s1, t2);
    result = text_catenate(result, s2);

    result
}

/*
 * textpos -
 *	  Return the position of the specified substring.
 *	  Implements the SQL POSITION() function.
 *	  Ref: A Guide To The SQL Standard, Date & Darwen, 1997
 * - thomas 1997-07-27
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn textpos(fcinfo: FunctionCallInfo) -> Datum {
    let str: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 0);
    let search_str: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 1);

    Int32GetDatum(text_position(str, search_str, PG_GET_COLLATION(fcinfo)) as int32)
}

/*
 * text_position -
 *	Does the real work for textpos()
 *
 * Inputs:
 *		t1 - string to be searched
 *		t2 - pattern to match within t1
 * Result:
 *		Character index of the first matched char, starting from 1,
 *		or 0 if no match.
 *
 *	This is broken out so it can be called directly by other string processing
 *	functions.
 */
unsafe fn text_position(t1: *mut text, t2: *mut text, collid: Oid) -> c_int {
    let mut state = text_position_state_new();
    let result: c_int;

    check_collation_set(collid);

    /* Empty needle always matches at position 1 */
    if VARSIZE_ANY_EXHDR(t2) < 1 {
        return 1;
    }

    /* Otherwise, can't match if haystack is shorter than needle */
    if VARSIZE_ANY_EXHDR(t1) < VARSIZE_ANY_EXHDR(t2)
        && (*pg_newlocale_from_collation(collid)).deterministic
    {
        return 0;
    }

    text_position_setup(t1, t2, collid, state.as_mut_ptr());
    /* don't need greedy mode here */
    (*state.as_mut_ptr()).greedy = false;

    if !text_position_next(state.as_mut_ptr()) {
        result = 0;
    } else {
        result = text_position_get_match_pos(state.as_mut_ptr());
    }
    text_position_cleanup(state.as_mut_ptr());
    result
}

/*
 * PERF: needles of at most this many bytes (and at least two) are searched
 * for without the Boyer-Moore-Horspool skip table; see
 * text_position_next_internal().
 */
const SHORT_NEEDLE_MAX: c_int = 8;

/*
 * A TextPositionState for text_position_setup() to fill in.  The C leaves
 * it uninitialized; text_position_next_internal() reads skiptablemask even
 * when text_position_setup() left it unset (it then does not use the
 * value), so that field, and last_match_len and last_match_len_tmp, are set
 * to zero.  text_position_setup() sets every other field, except the skip
 * table, which is read only where text_position_setup() has filled it in.
 *
 * PERF: this was MaybeUninit::zeroed(), which clears the whole state, skip
 * table included (over a kilobyte), on each call of text_position(),
 * replace_text(), split_part() and split_text(); no value read differs.
 */
#[inline(always)]
unsafe fn text_position_state_new() -> MaybeUninit<TextPositionState> {
    let mut state = MaybeUninit::<TextPositionState>::uninit();
    let p: *mut TextPositionState = state.as_mut_ptr();

    (&raw mut (*p).skiptablemask).write(0);
    (&raw mut (*p).last_match_len).write(0);
    (&raw mut (*p).last_match_len_tmp).write(0);
    state
}

/*
 * text_position_setup, text_position_next, text_position_cleanup -
 *	Component steps of text_position()
 *
 * These are broken out so that a string can be efficiently searched for
 * multiple occurrences of the same pattern.  text_position_next may be
 * called multiple times, and it advances to the next match on each call.
 * text_position_get_match_ptr() and text_position_get_match_pos() return
 * a pointer or 1-based character position of the last match, respectively.
 *
 * The "state" variable is normally just a local variable in the caller.
 *
 * NOTE: text_position_next skips over the matched portion.  For example,
 * searching for "xx" in "xxx" returns only one match, not two.
 */

#[allow(clippy::if_same_then_else, clippy::needless_bool_assign)] /* as the C has it */
unsafe fn text_position_setup(
    t1: *mut text,
    t2: *mut text,
    collid: Oid,
    state: *mut TextPositionState,
) {
    let len1: c_int = VARSIZE_ANY_EXHDR(t1) as c_int;
    let len2: c_int = VARSIZE_ANY_EXHDR(t2) as c_int;

    check_collation_set(collid);

    (*state).locale = pg_newlocale_from_collation_cached(collid);

    /*
     * Most callers need greedy mode, but some might want to unset this to
     * optimize.
     */
    (*state).greedy = true;

    Assert!(len2 > 0);

    /*
     * Even with a multi-byte encoding, we perform the search using the raw
     * byte sequence, ignoring multibyte issues.  For UTF-8, that works fine,
     * because in UTF-8 the byte sequence of one character cannot contain
     * another character.  For other multi-byte encodings, we do the search
     * initially as a simple byte search, ignoring multibyte issues, but
     * verify afterwards that the match we found is at a character boundary,
     * and continue the search if it was a false match.
     */
    if pg_database_encoding_max_length() == 1 {
        (*state).is_multibyte_char_in_char = false;
    } else if GetDatabaseEncoding() == PG_UTF8 as c_int {
        (*state).is_multibyte_char_in_char = false;
    } else {
        (*state).is_multibyte_char_in_char = true;
    }

    (*state).str1 = VARDATA_ANY(t1);
    (*state).str2 = VARDATA_ANY(t2);
    (*state).len1 = len1;
    (*state).len2 = len2;
    (*state).last_match = null_mut();
    (*state).refpoint = (*state).str1;
    (*state).refpos = 0;

    /*
     * Prepare the skip table for Boyer-Moore-Horspool searching.  In these
     * notes we use the terminology that the "haystack" is the string to be
     * searched (t1) and the "needle" is the pattern being sought (t2).
     *
     * If the needle is empty or bigger than the haystack then there is no
     * point in wasting cycles initializing the table.  We also choose not to
     * use B-M-H for needles of length 1, since the skip table can't possibly
     * save anything in that case.
     *
     * (With nondeterministic collations, the search is already
     * multibyte-aware, so we don't need this.)
     *
     * PERF: the table is used only for needles longer than
     * SHORT_NEEDLE_MAX bytes (see text_position_next_internal()), so it
     * is built only for those; 19.0 builds it for any needle of two bytes
     * or more.
     */
    if len1 >= len2 && len2 > SHORT_NEEDLE_MAX && (*(*state).locale).deterministic {
        let searchlength: c_int = len1 - len2;
        let skiptablemask: c_int;
        let last: c_int;
        let mut i: c_int;
        let str2: *const c_char = (*state).str2;

        /*
         * First we must determine how much of the skip table to use.  The
         * declaration of TextPositionState allows up to 256 elements, but for
         * short search problems we don't really want to have to initialize so
         * many elements --- it would take too long in comparison to the
         * actual search time.  So we choose a useful skip table size based on
         * the haystack length minus the needle length.  The closer the needle
         * length is to the haystack length the less useful skipping becomes.
         *
         * Note: since we use bit-masking to select table elements, the skip
         * table size MUST be a power of 2, and so the mask must be 2^N-1.
         */
        if searchlength < 16 {
            skiptablemask = 3;
        } else if searchlength < 64 {
            skiptablemask = 7;
        } else if searchlength < 128 {
            skiptablemask = 15;
        } else if searchlength < 512 {
            skiptablemask = 31;
        } else if searchlength < 2048 {
            skiptablemask = 63;
        } else if searchlength < 4096 {
            skiptablemask = 127;
        } else {
            skiptablemask = 255;
        }
        (*state).skiptablemask = skiptablemask;

        /*
         * Initialize the skip table.  We set all elements to the needle
         * length, since this is the correct skip distance for any character
         * not found in the needle.
         */
        i = 0;
        while i <= skiptablemask {
            (*state).skiptable[i as usize] = len2;
            i += 1;
        }

        /*
         * Now examine the needle.  For each character except the last one,
         * set the corresponding table element to the appropriate skip
         * distance.  Note that when two characters share the same skip table
         * entry, the one later in the needle must determine the skip
         * distance.
         */
        last = len2 - 1;

        i = 0;
        while i < last {
            (*state).skiptable
                [((*str2.offset(i as isize) as c_uchar as c_int) & skiptablemask) as usize] =
                last - i;
            i += 1;
        }
    }
}

/*
 * Advance to the next match, starting from the end of the previous match
 * (or the beginning of the string, on first call).  Returns true if a match
 * is found.
 *
 * Note that this refuses to match an empty-string needle.  Most callers
 * will have handled that case specially and we'll never see it here.
 */
unsafe fn text_position_next(state: *mut TextPositionState) -> bool {
    let needle_len: c_int = (*state).len2;
    let mut start_ptr: *mut c_char;
    let mut matchptr: *mut c_char;

    if needle_len <= 0 {
        return false; /* result for empty pattern */
    }

    /* Start from the point right after the previous match. */
    if !(*state).last_match.is_null() {
        start_ptr = (*state).last_match.offset((*state).last_match_len as isize);
    } else {
        start_ptr = (*state).str1;
    }

    'retry: loop {
        matchptr = text_position_next_internal(start_ptr, state);

        if matchptr.is_null() {
            return false;
        }

        /*
         * Found a match for the byte sequence.  If this is a multibyte encoding,
         * where one character's byte sequence can appear inside a longer
         * multi-byte character, we need to verify that the match was at a
         * character boundary, not in the middle of a multi-byte character.
         */
        if (*state).is_multibyte_char_in_char && (*(*state).locale).deterministic {
            let haystack_end: *const c_char = (*state).str1.offset((*state).len1 as isize);

            /* Walk one character at a time, until we reach the match. */

            /* the search should never move backwards. */
            Assert!((*state).refpoint <= matchptr);

            while (*state).refpoint < matchptr {
                /* step to next character. */
                (*state).refpoint = (*state)
                    .refpoint
                    .offset(pg_mblen_range((*state).refpoint, haystack_end) as isize);
                (*state).refpos += 1;

                /*
                 * If we stepped over the match's start position, then it was a
                 * false positive, where the byte sequence appeared in the middle
                 * of a multi-byte character.  Skip it, and continue the search at
                 * the next character boundary.
                 */
                if (*state).refpoint > matchptr {
                    start_ptr = (*state).refpoint;
                    continue 'retry;
                }
            }
        }

        break;
    }

    (*state).last_match = matchptr;
    (*state).last_match_len = (*state).last_match_len_tmp;
    true
}

/*
 * Subroutine of text_position_next().  This searches for the raw byte
 * sequence, ignoring any multi-byte encoding issues.  Returns the first
 * match starting at 'start_ptr', or NULL if no match is found.
 */
unsafe fn text_position_next_internal(
    start_ptr: *mut c_char,
    state: *mut TextPositionState,
) -> *mut c_char {
    let haystack_len: c_int = (*state).len1;
    let needle_len: c_int = (*state).len2;
    let skiptablemask: c_int = (*state).skiptablemask;
    let haystack: *const c_char = (*state).str1;
    let needle: *const c_char = (*state).str2;
    let haystack_end: *const c_char = haystack.offset(haystack_len as isize);
    let mut hptr: *const c_char;

    Assert!(start_ptr as *const c_char >= haystack && start_ptr as *const c_char <= haystack_end);
    Assert!(needle_len > 0);

    (*state).last_match_len_tmp = needle_len;

    if !(*(*state).locale).deterministic {
        /*
         * With a nondeterministic collation, we have to use an unoptimized
         * route.  We walk through the haystack and see if at each position
         * there is a substring of the remaining string that is equal to the
         * needle under the given collation.
         *
         * Note, the found substring could have a different length than the
         * needle.  Callers that want to skip over the found string need to
         * read the length of the found substring from last_match_len rather
         * than just using the length of their needle.
         *
         * Most callers will require "greedy" semantics, meaning that we need
         * to find the longest such substring, not the shortest.  For callers
         * that don't need greedy semantics, we can finish on the first match.
         *
         * This loop depends on the assumption that the needle is nonempty and
         * any matching substring must also be nonempty.  (Even if the
         * collation would accept an empty match, returning one would send
         * callers that search for successive matches into an infinite loop.)
         */
        let mut result_hptr: *const c_char = core::ptr::null();

        hptr = start_ptr;
        while hptr < haystack_end {
            let mut test_end: *const c_char;

            /*
             * First check the common case that there is a match in the
             * haystack of exactly the length of the needle.
             */
            if !(*state).greedy
                && haystack_end.offset_from(hptr) >= needle_len as isize
                && pg_strncoll(
                    hptr,
                    needle_len as usize,
                    needle,
                    needle_len as usize,
                    (*state).locale,
                ) == 0
            {
                return hptr as *mut c_char;
            }

            /*
             * Else check if any of the non-empty substrings starting at hptr
             * compare equal to the needle.
             */
            test_end = hptr;
            loop {
                test_end = test_end.offset(pg_mblen_range(test_end, haystack_end) as isize);
                if pg_strncoll(
                    hptr,
                    test_end.offset_from(hptr) as usize,
                    needle,
                    needle_len as usize,
                    (*state).locale,
                ) == 0
                {
                    (*state).last_match_len_tmp = test_end.offset_from(hptr) as c_int;
                    result_hptr = hptr;
                    if !(*state).greedy {
                        break;
                    }
                }
                if test_end >= haystack_end {
                    break;
                }
            }

            if !result_hptr.is_null() {
                break;
            }

            hptr = hptr.offset(pg_mblen_range(hptr, haystack_end) as isize);
        }

        return result_hptr as *mut c_char;
    } else if needle_len == 1 {
        /* No point in using B-M-H for a one-character needle */
        let nchar: c_char = *needle;

        /*
         * PERF: 19.0 compares the bytes of [start_ptr, haystack_end) with
         * nchar one by one and returns the first equal one, else falls
         * through to return NULL; pg_find_byte() finds that same first
         * occurrence (or returns the span's length if there is none).
         */
        hptr = start_ptr;
        if hptr < haystack_end {
            let span: usize = haystack_end.offset_from(hptr) as usize;
            let n: usize = pg_find_byte(hptr, span, nchar);

            if n < span {
                return hptr.add(n) as *mut c_char;
            }
        }
    } else if needle_len <= SHORT_NEEDLE_MAX {
        /*
         * PERF: 19.0 uses the Boyer-Moore-Horspool loop below for every
         * needle of two bytes or more.  That loop returns the leftmost
         * occurrence of the needle starting in [start_ptr, haystack_end -
         * needle_len], or NULL: its shifts never pass over an occurrence.
         * For a short needle this finds that same leftmost occurrence by
         * looking, eight positions at a time, for the needle's first two
         * bytes (pg_find_byte_pair()), and comparing the rest of the needle
         * at each such position, left to right.
         *
         * The span given to pg_find_byte_pair() is the nstarts possible
         * starting positions plus one byte, so that the second byte is
         * there for each of them (the span ends at most at haystack_end - 1,
         * needle_len >= 2); a result at or past nstarts is no start.
         */
        let nstarts: isize = haystack_end.offset_from(start_ptr) - needle_len as isize + 1;
        let c0: c_char = *needle;
        let c1: c_char = *needle.add(1);
        let mut y: isize = 0;

        while y < nstarts {
            let rem: usize = (nstarts - y) as usize;
            let k: usize = pg_find_byte_pair(start_ptr.offset(y), rem + 1, c0, c1);

            if k >= rem {
                break;
            }
            hptr = start_ptr.offset(y).add(k);
            if bytes_equal(hptr.add(2), needle.add(2), needle_len as usize - 2) {
                return hptr as *mut c_char;
            }
            y += k as isize + 1;
        }
    } else {
        let needle_last: *const c_char = needle.offset((needle_len - 1) as isize);

        /* Start at startpos plus the length of the needle */
        hptr = (start_ptr as *const c_char)
            .wrapping_offset(needle_len as isize)
            .wrapping_offset(-1);
        while hptr < haystack_end {
            /* Match the needle scanning *backward* */
            let mut nptr: *const c_char;
            let mut p: *const c_char;

            nptr = needle_last;
            p = hptr;
            while *nptr == *p {
                /* Matched it all?	If so, return 1-based position */
                if nptr == needle {
                    return p as *mut c_char;
                }
                nptr = nptr.sub(1);
                p = p.sub(1);
            }

            /*
             * No match, so use the haystack char at hptr to decide how far to
             * advance.  If the needle had any occurrence of that character
             * (or more precisely, one sharing the same skiptable entry)
             * before its last character, then we advance far enough to align
             * the last such needle character with that haystack position.
             * Otherwise we can advance by the whole needle length.
             */
            hptr = hptr.wrapping_offset(
                (*state).skiptable[((*hptr as c_uchar as c_int) & skiptablemask) as usize] as isize,
            );
        }
    }

    null_mut() /* not found */
}

/*
 * Return a pointer to the current match.
 *
 * The returned pointer points into the original haystack string.
 */
unsafe fn text_position_get_match_ptr(state: *mut TextPositionState) -> *mut c_char {
    (*state).last_match
}

/*
 * Return the offset of the current match.
 *
 * The offset is in characters, 1-based.
 */
unsafe fn text_position_get_match_pos(state: *mut TextPositionState) -> c_int {
    /* Convert the byte position to char position. */
    (*state).refpos = (*state).refpos.wrapping_add(pg_mbstrlen_with_len(
        (*state).refpoint,
        (*state).last_match.offset_from((*state).refpoint) as c_int,
    ));
    (*state).refpoint = (*state).last_match;
    (*state).refpos + 1
}

/*
 * Reset search state to the initial state installed by text_position_setup.
 *
 * The next call to text_position_next will search from the beginning
 * of the string.
 */
unsafe fn text_position_reset(state: *mut TextPositionState) {
    (*state).last_match = null_mut();
    (*state).refpoint = (*state).str1;
    (*state).refpos = 0;
}

#[allow(unused_variables)]
unsafe fn text_position_cleanup(state: *mut TextPositionState) {
    /* no cleanup needed */
}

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

/*
 * varstr_cmp()
 *
 * Comparison function for text strings with given lengths, using the
 * appropriate locale. Returns an integer less than, equal to, or greater than
 * zero, indicating whether arg1 is less than, equal to, or greater than arg2.
 *
 * Note: many functions that depend on this are marked leakproof; therefore,
 * avoid reporting the actual contents of the input when throwing errors.
 * All errors herein should be things that can't happen except on corrupt
 * data, anyway; otherwise we will have trouble with indexing strings that
 * would cause them.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn varstr_cmp(
    arg1: *const c_char,
    len1: c_int,
    arg2: *const c_char,
    len2: c_int,
    collid: Oid,
) -> c_int {
    let mut result: c_int;
    let mylocale: pg_locale_t;

    check_collation_set(collid);

    mylocale = pg_newlocale_from_collation(collid);

    if (*mylocale).collate_is_c {
        result = memcmp(
            arg1 as *const c_void,
            arg2 as *const c_void,
            Min(len1, len2) as usize,
        );
        if (result == 0) && (len1 != len2) {
            result = if len1 < len2 { -1 } else { 1 };
        }
    } else {
        /*
         * memcmp() can't tell us which of two unequal strings sorts first,
         * but it's a cheap way to tell if they're equal.  Testing shows that
         * memcmp() followed by strcoll() is only trivially slower than
         * strcoll() by itself, so we don't lose much if this doesn't work out
         * very often, and if it does - for example, because there are many
         * equal strings in the input - then we win big by avoiding expensive
         * collation-aware comparisons.
         */
        if len1 == len2 && memcmp(arg1 as *const c_void, arg2 as *const c_void, len1 as usize) == 0
        {
            return 0;
        }

        result = pg_strncoll(arg1, len1 as usize, arg2, len2 as usize, mylocale);

        /* Break tie if necessary. */
        if result == 0 && (*mylocale).deterministic {
            result = memcmp(
                arg1 as *const c_void,
                arg2 as *const c_void,
                Min(len1, len2) as usize,
            );
            if (result == 0) && (len1 != len2) {
                result = if len1 < len2 { -1 } else { 1 };
            }
        }
    }

    result
}

/*
 * text_cmp()
 * Internal comparison function for text strings.
 * Returns -1, 0 or 1
 */
unsafe fn text_cmp(arg1: *mut text, arg2: *mut text, collid: Oid) -> c_int {
    let a1p: *mut c_char;
    let a2p: *mut c_char;
    let len1: c_int;
    let len2: c_int;

    a1p = VARDATA_ANY(arg1);
    a2p = VARDATA_ANY(arg2);

    len1 = VARSIZE_ANY_EXHDR(arg1) as c_int;
    len2 = VARSIZE_ANY_EXHDR(arg2) as c_int;

    varstr_cmp(a1p, len1, a2p, len2, collid)
}

/*
 * Comparison functions for text strings.
 *
 * Note: btree indexes need these routines not to leak memory; therefore,
 * be careful to free working copies of toasted datums.  Most places don't
 * need to be so careful.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn texteq(fcinfo: FunctionCallInfo) -> Datum {
    let collid: Oid = PG_GET_COLLATION(fcinfo);
    #[allow(unused_assignments)] /* the C initializes it to 0, then assigns */
    let mut mylocale: pg_locale_t = null_mut();
    let result: bool;

    check_collation_set(collid);

    mylocale = pg_newlocale_from_collation_cached(collid);

    if (*mylocale).deterministic {
        let arg1: Datum = PG_GETARG_DATUM(fcinfo, 0);
        let arg2: Datum = PG_GETARG_DATUM(fcinfo, 1);
        let len1: Size;
        let len2: Size;

        /*
         * Since we only care about equality or not-equality, we can avoid all
         * the expense of strcoll() here, and just do bitwise comparison.  In
         * fact, we don't even have to do a bitwise comparison if we can show
         * the lengths of the strings are unequal; which might save us from
         * having to detoast one or both values.
         */
        len1 = toast_raw_datum_size_fast(arg1);
        len2 = toast_raw_datum_size_fast(arg2);
        if len1 != len2 {
            result = false;
        } else {
            let targ1: *mut text = DatumGetTextPP_fast(arg1);
            let targ2: *mut text = DatumGetTextPP_fast(arg2);

            /* PERF: memcmp(...) == 0 in 19.0; see bytes_equal() */
            result = bytes_equal(
                VARDATA_ANY(targ1),
                VARDATA_ANY(targ2),
                len1.wrapping_sub(VARHDRSZ as Size),
            );

            PG_FREE_IF_COPY(fcinfo, targ1, 0);
            PG_FREE_IF_COPY(fcinfo, targ2, 1);
        }
    } else {
        let arg1: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
        let arg2: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);

        result = text_cmp(arg1, arg2, collid) == 0;

        PG_FREE_IF_COPY(fcinfo, arg1, 0);
        PG_FREE_IF_COPY(fcinfo, arg2, 1);
    }

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn textne(fcinfo: FunctionCallInfo) -> Datum {
    let collid: Oid = PG_GET_COLLATION(fcinfo);
    let mylocale: pg_locale_t;
    let result: bool;

    check_collation_set(collid);

    mylocale = pg_newlocale_from_collation_cached(collid);

    if (*mylocale).deterministic {
        let arg1: Datum = PG_GETARG_DATUM(fcinfo, 0);
        let arg2: Datum = PG_GETARG_DATUM(fcinfo, 1);
        let len1: Size;
        let len2: Size;

        /* See comment in texteq() */
        len1 = toast_raw_datum_size_fast(arg1);
        len2 = toast_raw_datum_size_fast(arg2);
        if len1 != len2 {
            result = true;
        } else {
            let targ1: *mut text = DatumGetTextPP_fast(arg1);
            let targ2: *mut text = DatumGetTextPP_fast(arg2);

            /* PERF: memcmp(...) != 0 in 19.0; see bytes_equal() */
            result = !bytes_equal(
                VARDATA_ANY(targ1),
                VARDATA_ANY(targ2),
                len1.wrapping_sub(VARHDRSZ as Size),
            );

            PG_FREE_IF_COPY(fcinfo, targ1, 0);
            PG_FREE_IF_COPY(fcinfo, targ2, 1);
        }
    } else {
        let arg1: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
        let arg2: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);

        result = text_cmp(arg1, arg2, collid) != 0;

        PG_FREE_IF_COPY(fcinfo, arg1, 0);
        PG_FREE_IF_COPY(fcinfo, arg2, 1);
    }

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_lt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 0);
    let arg2: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 1);
    let result: bool;

    result = text_cmp(arg1, arg2, PG_GET_COLLATION(fcinfo)) < 0;

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_le(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 0);
    let arg2: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 1);
    let result: bool;

    result = text_cmp(arg1, arg2, PG_GET_COLLATION(fcinfo)) <= 0;

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_gt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 0);
    let arg2: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 1);
    let result: bool;

    result = text_cmp(arg1, arg2, PG_GET_COLLATION(fcinfo)) > 0;

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_ge(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 0);
    let arg2: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 1);
    let result: bool;

    result = text_cmp(arg1, arg2, PG_GET_COLLATION(fcinfo)) >= 0;

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_starts_with(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(text_starts_with);
    let arg1: Datum = PG_GETARG_DATUM(fcinfo, 0);
    let arg2: Datum = PG_GETARG_DATUM(fcinfo, 1);
    let collid: Oid = PG_GET_COLLATION(fcinfo);
    let mylocale: pg_locale_t;
    let result: bool;
    let len1: Size;
    let len2: Size;

    check_collation_set(collid);

    mylocale = pg_newlocale_from_collation(collid);

    if !(*mylocale).deterministic {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("nondeterministic collations are not supported for substring searches")
        );
    }

    len1 = toast_raw_datum_size(arg1);
    len2 = toast_raw_datum_size(arg2);
    if len2 > len1 {
        result = false;
    } else {
        let targ1: *mut text = text_substring(arg1, 1, len2 as int32, false);
        let targ2: *mut text = DatumGetTextPP(arg2);

        result = memcmp(
            VARDATA_ANY(targ1) as *const c_void,
            VARDATA_ANY(targ2) as *const c_void,
            VARSIZE_ANY_EXHDR(targ2),
        ) == 0;

        PG_FREE_IF_COPY(fcinfo, targ1, 0);
        PG_FREE_IF_COPY(fcinfo, targ2, 1);
    }

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bttextcmp(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 0);
    let arg2: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 1);
    let result: int32;

    result = text_cmp(arg1, arg2, PG_GET_COLLATION(fcinfo));

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    Int32GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bttextsortsupport(fcinfo: FunctionCallInfo) -> Datum {
    let ssup: SortSupport = PG_GETARG_POINTER(fcinfo, 0) as SortSupport;
    let collid: Oid = (*ssup).ssup_collation;
    let oldcontext: MemoryContext;

    oldcontext = MemoryContextSwitchTo((*ssup).ssup_cxt);

    /* Use generic string SortSupport */
    varstr_sortsupport(ssup, TEXTOID as Oid, collid);

    MemoryContextSwitchTo(oldcontext);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * Generic sortsupport interface for character type's operator classes.
 * Includes locale support, and support for BpChar semantics (i.e. removing
 * trailing spaces before comparison).
 *
 * Relies on the assumption that text, VarChar, and BpChar all have the
 * same representation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn varstr_sortsupport(ssup: SortSupport, typid: Oid, collid: Oid) {
    let mut abbreviate: bool = (*ssup).abbreviate;
    let mut collate_c: bool = false;
    let sss: *mut VarStringSortSupport;
    let locale: pg_locale_t;

    check_collation_set(collid);

    locale = pg_newlocale_from_collation(collid);

    /*
     * If possible, set ssup->comparator to a function which can be used to
     * directly compare two datums.  If we can do this, we'll avoid the
     * overhead of a trip through the fmgr layer for every comparison, which
     * can be substantial.
     *
     * Most typically, we'll set the comparator to varlenafastcmp_locale,
     * which uses strcoll() to perform comparisons.  We use that for the
     * BpChar case too, but type NAME uses namefastcmp_locale. However, if
     * LC_COLLATE = C, we can make things quite a bit faster with
     * varstrfastcmp_c, bpcharfastcmp_c, or namefastcmp_c, all of which use
     * memcmp() rather than strcoll().
     */
    if (*locale).collate_is_c {
        if typid == BPCHAROID as Oid {
            (*ssup).comparator = Some(bpcharfastcmp_c);
        } else if typid == NAMEOID as Oid {
            (*ssup).comparator = Some(namefastcmp_c);
            /* Not supporting abbreviation with type NAME, for now */
            abbreviate = false;
        } else {
            (*ssup).comparator = Some(varstrfastcmp_c);
        }

        collate_c = true;
    } else {
        /*
         * We use varlenafastcmp_locale except for type NAME.
         */
        if typid == NAMEOID as Oid {
            (*ssup).comparator = Some(namefastcmp_locale);
            /* Not supporting abbreviation with type NAME, for now */
            abbreviate = false;
        } else {
            (*ssup).comparator = Some(varlenafastcmp_locale);
        }

        /*
         * Unfortunately, it seems that abbreviation for non-C collations is
         * broken on many common platforms; see pg_strxfrm_enabled().
         *
         * Even apart from the risk of broken locales, it's possible that
         * there are platforms where the use of abbreviated keys should be
         * disabled at compile time.  For example, macOS's strxfrm()
         * implementation is known to not effectively concentrate a
         * significant amount of entropy from the original string in earlier
         * transformed blobs.  It's possible that other supported platforms
         * are similarly encumbered.  So, if we ever get past disabling this
         * categorically, we may still want or need to disable it for
         * particular platforms.
         */
        if !pg_strxfrm_enabled(locale) {
            abbreviate = false;
        }
    }

    /*
     * If we're using abbreviated keys, or if we're using a locale-aware
     * comparison, we need to initialize a VarStringSortSupport object. Both
     * cases will make use of the temporary buffers we initialize here for
     * scratch space (and to detect requirement for BpChar semantics from
     * caller), and the abbreviation case requires additional state.
     */
    if abbreviate || !collate_c {
        sss = palloc_object::<VarStringSortSupport>();
        (*sss).buf1 = palloc(TEXTBUFLEN as Size) as *mut c_char;
        (*sss).buflen1 = TEXTBUFLEN;
        (*sss).buf2 = palloc(TEXTBUFLEN as Size) as *mut c_char;
        (*sss).buflen2 = TEXTBUFLEN;
        /* Start with invalid values */
        (*sss).last_len1 = -1;
        (*sss).last_len2 = -1;
        /* Initialize */
        (*sss).last_returned = 0;
        if collate_c {
            (*sss).locale = null_mut();
        } else {
            (*sss).locale = locale;
        }

        /*
         * To avoid somehow confusing a strxfrm() blob and an original string,
         * constantly keep track of the variety of data that buf1 and buf2
         * currently contain.
         *
         * Comparisons may be interleaved with conversion calls.  Frequently,
         * conversions and comparisons are batched into two distinct phases,
         * but the correctness of caching cannot hinge upon this.  For
         * comparison caching, buffer state is only trusted if cache_blob is
         * found set to false, whereas strxfrm() caching only trusts the state
         * when cache_blob is found set to true.
         *
         * Arbitrarily initialize cache_blob to true.
         */
        (*sss).cache_blob = true;
        (*sss).collate_c = collate_c;
        (*sss).typid = typid;
        (*ssup).ssup_extra = sss as *mut c_void;

        /*
         * If possible, plan to use the abbreviated keys optimization.  The
         * core code may switch back to authoritative comparator should
         * abbreviation be aborted.
         */
        if abbreviate {
            (*sss).prop_card = 0.20;
            initHyperLogLog(&raw mut (*sss).abbr_card, 10);
            initHyperLogLog(&raw mut (*sss).full_card, 10);
            (*ssup).abbrev_full_comparator = (*ssup).comparator;
            (*ssup).comparator = Some(ssup_datum_unsigned_cmp);
            (*ssup).abbrev_converter = Some(varstr_abbrev_convert);
            (*ssup).abbrev_abort = Some(varstr_abbrev_abort);
        }
    }
}

/*
 * The comparators, varstr_abbrev_convert and varstr_abbrev_abort below are
 * static in the C, but stored in C function pointers, so they have the C ABI.
 */

/*
 * sortsupport comparison func (for C locale case)
 */
#[allow(unused_variables)]
unsafe extern "C" fn varstrfastcmp_c(x: Datum, y: Datum, ssup: SortSupport) -> c_int {
    let arg1: *mut VarString = DatumGetVarStringPP(x);
    let arg2: *mut VarString = DatumGetVarStringPP(y);
    let a1p: *mut c_char;
    let a2p: *mut c_char;
    let len1: c_int;
    let len2: c_int;
    let mut result: c_int;

    a1p = VARDATA_ANY(arg1);
    a2p = VARDATA_ANY(arg2);

    len1 = VARSIZE_ANY_EXHDR(arg1) as c_int;
    len2 = VARSIZE_ANY_EXHDR(arg2) as c_int;

    result = memcmp(
        a1p as *const c_void,
        a2p as *const c_void,
        Min(len1, len2) as usize,
    );
    if (result == 0) && (len1 != len2) {
        result = if len1 < len2 { -1 } else { 1 };
    }

    /* We can't afford to leak memory here. */
    if PointerGetDatum(arg1) != x {
        pfree(arg1 as *mut c_void);
    }
    if PointerGetDatum(arg2) != y {
        pfree(arg2 as *mut c_void);
    }

    result
}

/*
 * sortsupport comparison func (for BpChar C locale case)
 *
 * BpChar outsources its sortsupport to this module.  Specialization for the
 * varstr_sortsupport BpChar case, modeled on
 * internal_bpchar_pattern_compare().
 */
#[allow(unused_variables)]
unsafe extern "C" fn bpcharfastcmp_c(x: Datum, y: Datum, ssup: SortSupport) -> c_int {
    let arg1: *mut BpChar = DatumGetBpCharPP(x);
    let arg2: *mut BpChar = DatumGetBpCharPP(y);
    let a1p: *mut c_char;
    let a2p: *mut c_char;
    let len1: c_int;
    let len2: c_int;
    let mut result: c_int;

    a1p = VARDATA_ANY(arg1);
    a2p = VARDATA_ANY(arg2);

    len1 = bpchartruelen(a1p, VARSIZE_ANY_EXHDR(arg1) as c_int);
    len2 = bpchartruelen(a2p, VARSIZE_ANY_EXHDR(arg2) as c_int);

    result = memcmp(
        a1p as *const c_void,
        a2p as *const c_void,
        Min(len1, len2) as usize,
    );
    if (result == 0) && (len1 != len2) {
        result = if len1 < len2 { -1 } else { 1 };
    }

    /* We can't afford to leak memory here. */
    if PointerGetDatum(arg1) != x {
        pfree(arg1 as *mut c_void);
    }
    if PointerGetDatum(arg2) != y {
        pfree(arg2 as *mut c_void);
    }

    result
}

/*
 * sortsupport comparison func (for NAME C locale case)
 */
#[allow(unused_variables)]
unsafe extern "C" fn namefastcmp_c(x: Datum, y: Datum, ssup: SortSupport) -> c_int {
    let arg1: Name = DatumGetName(x);
    let arg2: Name = DatumGetName(y);

    strncmp(NameStr(arg1), NameStr(arg2), NAMEDATALEN as usize)
}

/*
 * sortsupport comparison func (for locale case with all varlena types)
 */
unsafe extern "C" fn varlenafastcmp_locale(x: Datum, y: Datum, ssup: SortSupport) -> c_int {
    let arg1: *mut VarString = DatumGetVarStringPP(x);
    let arg2: *mut VarString = DatumGetVarStringPP(y);
    let a1p: *mut c_char;
    let a2p: *mut c_char;
    let len1: c_int;
    let len2: c_int;
    let result: c_int;

    a1p = VARDATA_ANY(arg1);
    a2p = VARDATA_ANY(arg2);

    len1 = VARSIZE_ANY_EXHDR(arg1) as c_int;
    len2 = VARSIZE_ANY_EXHDR(arg2) as c_int;

    result = varstrfastcmp_locale(a1p, len1, a2p, len2, ssup);

    /* We can't afford to leak memory here. */
    if PointerGetDatum(arg1) != x {
        pfree(arg1 as *mut c_void);
    }
    if PointerGetDatum(arg2) != y {
        pfree(arg2 as *mut c_void);
    }

    result
}

/*
 * sortsupport comparison func (for locale case with NAME type)
 */
unsafe extern "C" fn namefastcmp_locale(x: Datum, y: Datum, ssup: SortSupport) -> c_int {
    let arg1: Name = DatumGetName(x);
    let arg2: Name = DatumGetName(y);

    varstrfastcmp_locale(
        NameStr(arg1),
        strlen(NameStr(arg1)) as c_int,
        NameStr(arg2),
        strlen(NameStr(arg2)) as c_int,
        ssup,
    )
}

/*
 * sortsupport comparison func for locale cases
 */
unsafe fn varstrfastcmp_locale(
    a1p: *mut c_char,
    mut len1: c_int,
    a2p: *mut c_char,
    mut len2: c_int,
    ssup: SortSupport,
) -> c_int {
    let sss: *mut VarStringSortSupport = (*ssup).ssup_extra as *mut VarStringSortSupport;
    let mut result: c_int;
    let mut arg1_match: bool;

    /* Fast pre-check for equality, as discussed in varstr_cmp() */
    if len1 == len2 && memcmp(a1p as *const c_void, a2p as *const c_void, len1 as usize) == 0 {
        /*
         * No change in buf1 or buf2 contents, so avoid changing last_len1 or
         * last_len2.  Existing contents of buffers might still be used by
         * next call.
         *
         * It's fine to allow the comparison of BpChar padding bytes here,
         * even though that implies that the memcmp() will usually be
         * performed for BpChar callers (though multibyte characters could
         * still prevent that from occurring).  The memcmp() is still very
         * cheap, and BpChar's funny semantics have us remove trailing spaces
         * (not limited to padding), so we need make no distinction between
         * padding space characters and "real" space characters.
         */
        return 0;
    }

    if (*sss).typid == BPCHAROID as Oid {
        /* Get true number of bytes, ignoring trailing spaces */
        len1 = bpchartruelen(a1p, len1);
        len2 = bpchartruelen(a2p, len2);
    }

    if len1 >= (*sss).buflen1 {
        (*sss).buflen1 = Max(
            len1.wrapping_add(1) as Size,
            Min((*sss).buflen1.wrapping_mul(2) as Size, MaxAllocSize),
        ) as c_int;
        (*sss).buf1 = repalloc((*sss).buf1 as *mut c_void, (*sss).buflen1 as Size) as *mut c_char;
    }
    if len2 >= (*sss).buflen2 {
        (*sss).buflen2 = Max(
            len2.wrapping_add(1) as Size,
            Min((*sss).buflen2.wrapping_mul(2) as Size, MaxAllocSize),
        ) as c_int;
        (*sss).buf2 = repalloc((*sss).buf2 as *mut c_void, (*sss).buflen2 as Size) as *mut c_char;
    }

    /*
     * We're likely to be asked to compare the same strings repeatedly, and
     * memcmp() is so much cheaper than strcoll() that it pays to try to cache
     * comparisons, even though in general there is no reason to think that
     * that will work out (every string datum may be unique).  Caching does
     * not slow things down measurably when it doesn't work out, and can speed
     * things up by rather a lot when it does.  In part, this is because the
     * memcmp() compares data from cachelines that are needed in L1 cache even
     * when the last comparison's result cannot be reused.
     */
    arg1_match = true;
    if len1 != (*sss).last_len1
        || memcmp(
            (*sss).buf1 as *const c_void,
            a1p as *const c_void,
            len1 as usize,
        ) != 0
    {
        arg1_match = false;
        memcpy(
            (*sss).buf1 as *mut c_void,
            a1p as *const c_void,
            len1 as usize,
        );
        *(*sss).buf1.offset(len1 as isize) = b'\0' as c_char;
        (*sss).last_len1 = len1;
    }

    /*
     * If we're comparing the same two strings as last time, we can return the
     * same answer without calling strcoll() again.  This is more likely than
     * it seems (at least with moderate to low cardinality sets), because
     * quicksort compares the same pivot against many values.
     */
    if len2 != (*sss).last_len2
        || memcmp(
            (*sss).buf2 as *const c_void,
            a2p as *const c_void,
            len2 as usize,
        ) != 0
    {
        memcpy(
            (*sss).buf2 as *mut c_void,
            a2p as *const c_void,
            len2 as usize,
        );
        *(*sss).buf2.offset(len2 as isize) = b'\0' as c_char;
        (*sss).last_len2 = len2;
    } else if arg1_match && !(*sss).cache_blob {
        /* Use result cached following last actual strcoll() call */
        return (*sss).last_returned;
    }

    result = pg_strcoll((*sss).buf1, (*sss).buf2, (*sss).locale);

    /* Break tie if necessary. */
    if result == 0 && (*(*sss).locale).deterministic {
        result = strcmp((*sss).buf1, (*sss).buf2);
    }

    /* Cache result, perhaps saving an expensive strcoll() call next time */
    (*sss).cache_blob = false;
    (*sss).last_returned = result;
    result
}

/*
 * PERF: the cardinality bookkeeping of varstr_abbrev_convert() without
 * calls.  Each of the three functions below gives exactly what the function
 * 19.0 calls there gives (hash_bytes(), hash_bytes_uint32() and
 * addHyperLogLog()); they are the same arithmetic, inlined, so the
 * estimates varstr_abbrev_abort() reads, and with them the decision to
 * abort abbreviation, are unchanged.
 *
 * abbrev_hash_bytes(): hash_bytes() on a little-endian machine.  Its two
 * paths, for aligned and unaligned keys, agree on every key: each 12-byte
 * block adds the three little-endian 32-bit words of the block to a, b and
 * c, and the last 0 to 11 bytes are added the same way with the missing
 * bytes taken as zero, except that the third word is shifted left by 8 (its
 * lowest byte is reserved for the length).  Here the words are loaded with
 * unaligned loads, and the tail is copied into a zeroed 12-byte buffer.
 * Big-endian machines call hash_bytes() itself.
 */
#[inline(always)]
fn abbrev_hash_mix(a: &mut uint32, b: &mut uint32, c: &mut uint32) {
    *a = a.wrapping_sub(*c);
    *a ^= c.rotate_left(4);
    *c = c.wrapping_add(*b);
    *b = b.wrapping_sub(*a);
    *b ^= a.rotate_left(6);
    *a = a.wrapping_add(*c);
    *c = c.wrapping_sub(*b);
    *c ^= b.rotate_left(8);
    *b = b.wrapping_add(*a);
    *a = a.wrapping_sub(*c);
    *a ^= c.rotate_left(16);
    *c = c.wrapping_add(*b);
    *b = b.wrapping_sub(*a);
    *b ^= a.rotate_left(19);
    *a = a.wrapping_add(*c);
    *c = c.wrapping_sub(*b);
    *c ^= b.rotate_left(4);
    *b = b.wrapping_add(*a);
}

#[inline(always)]
fn abbrev_hash_final(a: &mut uint32, b: &mut uint32, c: &mut uint32) {
    *c ^= *b;
    *c = c.wrapping_sub(b.rotate_left(14));
    *a ^= *c;
    *a = a.wrapping_sub(c.rotate_left(11));
    *b ^= *a;
    *b = b.wrapping_sub(a.rotate_left(25));
    *c ^= *b;
    *c = c.wrapping_sub(b.rotate_left(16));
    *a ^= *c;
    *a = a.wrapping_sub(c.rotate_left(4));
    *b ^= *a;
    *b = b.wrapping_sub(a.rotate_left(14));
    *c ^= *b;
    *c = c.wrapping_sub(b.rotate_left(24));
}

/*
 * The n bytes at k (0 <= n <= 8) as a little-endian integer, the missing
 * high bytes zero.  Two loads that may overlap: an overlapping byte lands at
 * the same place in both.
 */
#[cfg(target_endian = "little")]
#[inline(always)]
unsafe fn abbrev_hash_partial(k: *const c_uchar, n: uint32) -> u64 {
    let n: usize = n as usize;

    if n >= 4 {
        let first: u64 = u32::from_le(k.cast::<uint32>().read_unaligned()) as u64;
        let last: u64 = u32::from_le(k.add(n - 4).cast::<uint32>().read_unaligned()) as u64;

        first | (last << (8 * (n - 4)))
    } else if n > 0 {
        (*k as u64)
            | ((*k.add(n / 2) as u64) << (8 * (n / 2)))
            | ((*k.add(n - 1) as u64) << (8 * (n - 1)))
    } else {
        0
    }
}

#[cfg(target_endian = "little")]
#[inline(always)]
unsafe fn abbrev_hash_bytes(k: *const c_uchar, keylen: c_int) -> uint32 {
    let mut k: *const c_uchar = k;
    let mut len: uint32 = keylen as uint32;
    let mut c: uint32 = 0x9e3779b9_u32.wrapping_add(len).wrapping_add(3923095);
    let mut b: uint32 = c;
    let mut a: uint32 = c;

    while len >= 12 {
        a = a.wrapping_add(u32::from_le(k.cast::<uint32>().read_unaligned()));
        b = b.wrapping_add(u32::from_le(k.add(4).cast::<uint32>().read_unaligned()));
        c = c.wrapping_add(u32::from_le(k.add(8).cast::<uint32>().read_unaligned()));
        abbrev_hash_mix(&mut a, &mut b, &mut c);
        k = k.add(12);
        len -= 12;
    }
    if len > 0 {
        let lo: u64;
        let hi: u32;

        if len >= 8 {
            lo = u64::from_le(k.cast::<u64>().read_unaligned());
            hi = abbrev_hash_partial(k.add(8), len - 8) as u32;
        } else {
            lo = abbrev_hash_partial(k, len);
            hi = 0;
        }
        a = a.wrapping_add(lo as u32);
        b = b.wrapping_add((lo >> 32) as u32);
        c = c.wrapping_add(hi << 8);
    }
    abbrev_hash_final(&mut a, &mut b, &mut c);
    c
}

#[cfg(not(target_endian = "little"))]
#[inline(always)]
unsafe fn abbrev_hash_bytes(k: *const c_uchar, keylen: c_int) -> uint32 {
    hash_bytes(k, keylen)
}

/* PERF: hash_bytes_uint32(), inlined; see abbrev_hash_bytes. */
#[inline(always)]
fn abbrev_hash_uint32(k: uint32) -> uint32 {
    let mut c: uint32 = 0x9e3779b9_u32
        .wrapping_add(size_of::<uint32>() as uint32)
        .wrapping_add(3923095);
    let mut b: uint32 = c;
    let mut a: uint32 = c.wrapping_add(k);

    abbrev_hash_final(&mut a, &mut b, &mut c);
    c
}

/* PERF: addHyperLogLog(), inlined; see abbrev_hash_bytes. */
#[inline(always)]
unsafe fn abbrev_add_hll(cState: *mut hyperLogLogState, hash: uint32) {
    let width: u32 = (*cState).registerWidth as u32;
    /* the first registerWidth bits are the register's index */
    let index: uint32 = hash >> (32 - width);
    /* rho() of the remaining 32 - registerWidth bits */
    let x: uint32 = hash << width;
    let b: u32 = 32 - width;
    let count: u32 = if x == 0 {
        b + 1
    } else {
        let j: u32 = x.leading_zeros() + 1;
        if j > b { b + 1 } else { j }
    };
    let slot: *mut uint8 = (*cState).hashesArr.add(index as usize);

    *slot = Max(count as c_int, *slot as c_int) as uint8;
}

/*
 * Conversion routine for sortsupport.  Converts original to abbreviated key
 * representation.  Our encoding strategy is simple -- pack the first 8 bytes
 * of a strxfrm() blob into a Datum (on little-endian machines, the 8 bytes are
 * stored in reverse order), and treat it as an unsigned integer.  When the "C"
 * locale is used just memcpy() from original instead.
 */
unsafe extern "C" fn varstr_abbrev_convert(original: Datum, ssup: SortSupport) -> Datum {
    let max_prefix_bytes: usize = size_of::<Datum>();
    let sss: *mut VarStringSortSupport = (*ssup).ssup_extra as *mut VarStringSortSupport;
    let authoritative: *mut VarString = DatumGetVarStringPP(original);
    let authoritative_data: *mut c_char = VARDATA_ANY(authoritative);

    /* working state */
    let mut res: Datum = 0;
    let pres: *mut c_char;
    let mut len: c_int;
    let mut hash: uint32;

    pres = &raw mut res as *mut c_char;
    /* memset(), so any non-overwritten bytes are NUL */
    memset(pres as *mut c_void, 0, max_prefix_bytes);
    len = VARSIZE_ANY_EXHDR(authoritative) as c_int;

    /* Get number of bytes, ignoring trailing spaces */
    if (*sss).typid == BPCHAROID as Oid {
        len = bpchartruelen(authoritative_data, len);
    }

    'done: {
        /*
         * If we're using the C collation, use memcpy(), rather than strxfrm(), to
         * abbreviate keys.  The full comparator for the C locale is also
         * memcmp().  This should be faster than strxfrm().
         */
        if (*sss).collate_c {
            memcpy(
                pres as *mut c_void,
                authoritative_data as *const c_void,
                Min(len as usize, max_prefix_bytes),
            );
        } else {
            let mut bsize: Size;

            /*
             * We're not using the C collation, so fall back on strxfrm or ICU
             * analogs.
             */

            /* By convention, we use buffer 1 to store and NUL-terminate */
            if len >= (*sss).buflen1 {
                (*sss).buflen1 = Max(
                    len.wrapping_add(1) as Size,
                    Min((*sss).buflen1.wrapping_mul(2) as Size, MaxAllocSize),
                ) as c_int;
                (*sss).buf1 =
                    repalloc((*sss).buf1 as *mut c_void, (*sss).buflen1 as Size) as *mut c_char;
            }

            /* Might be able to reuse strxfrm() blob from last call */
            if (*sss).last_len1 == len
                && (*sss).cache_blob
                && memcmp(
                    (*sss).buf1 as *const c_void,
                    authoritative_data as *const c_void,
                    len as usize,
                ) == 0
            {
                memcpy(
                    pres as *mut c_void,
                    (*sss).buf2 as *const c_void,
                    Min(max_prefix_bytes, (*sss).last_len2 as usize),
                );
                /* No change affecting cardinality, so no hashing required */
                break 'done;
            }

            memcpy(
                (*sss).buf1 as *mut c_void,
                authoritative_data as *const c_void,
                len as usize,
            );

            /*
             * pg_strxfrm() and pg_strxfrm_prefix expect NUL-terminated strings.
             */
            *(*sss).buf1.offset(len as isize) = b'\0' as c_char;
            (*sss).last_len1 = len;

            if pg_strxfrm_prefix_enabled((*sss).locale) {
                if ((*sss).buflen2 as usize) < max_prefix_bytes {
                    (*sss).buflen2 = Max(
                        max_prefix_bytes,
                        Min((*sss).buflen2.wrapping_mul(2) as Size, MaxAllocSize),
                    ) as c_int;
                    (*sss).buf2 =
                        repalloc((*sss).buf2 as *mut c_void, (*sss).buflen2 as Size) as *mut c_char;
                }

                bsize =
                    pg_strxfrm_prefix((*sss).buf2, (*sss).buf1, max_prefix_bytes, (*sss).locale);
                (*sss).last_len2 = bsize as c_int;
            } else {
                /*
                 * Loop: Call pg_strxfrm(), possibly enlarge buffer, and try
                 * again.  The pg_strxfrm() function leaves the result buffer
                 * content undefined if the result did not fit, so we need to
                 * retry until everything fits, even though we only need the first
                 * few bytes in the end.
                 */
                loop {
                    bsize = pg_strxfrm(
                        (*sss).buf2,
                        (*sss).buf1,
                        (*sss).buflen2 as Size,
                        (*sss).locale,
                    );

                    (*sss).last_len2 = bsize as c_int;
                    if bsize < (*sss).buflen2 as Size {
                        break;
                    }

                    /*
                     * Grow buffer and retry.
                     */
                    (*sss).buflen2 = Max(
                        bsize.wrapping_add(1),
                        Min((*sss).buflen2.wrapping_mul(2) as Size, MaxAllocSize),
                    ) as c_int;
                    (*sss).buf2 =
                        repalloc((*sss).buf2 as *mut c_void, (*sss).buflen2 as Size) as *mut c_char;
                }
            }

            /*
             * Every Datum byte is always compared.  This is safe because the
             * strxfrm() blob is itself NUL terminated, leaving no danger of
             * misinterpreting any NUL bytes not intended to be interpreted as
             * logically representing termination.
             */
            memcpy(
                pres as *mut c_void,
                (*sss).buf2 as *const c_void,
                Min(max_prefix_bytes, bsize),
            );
        }

        /*
         * Maintain approximate cardinality of both abbreviated keys and original,
         * authoritative keys using HyperLogLog.  Used as cheap insurance against
         * the worst case, where we do many string transformations for no saving
         * in full strcoll()-based comparisons.  These statistics are used by
         * varstr_abbrev_abort().
         *
         * First, Hash key proper, or a significant fraction of it.  Mix in length
         * in order to compensate for cases where differences are past
         * PG_CACHE_LINE_SIZE bytes, so as to limit the overhead of hashing.
         */
        /* PERF: hash_any(), hash_uint32() and addHyperLogLog() inlined */
        hash = abbrev_hash_bytes(
            authoritative_data as *const c_uchar,
            Min(len, PG_CACHE_LINE_SIZE),
        );

        if len > PG_CACHE_LINE_SIZE {
            hash ^= abbrev_hash_uint32(len as uint32);
        }

        abbrev_add_hll(&raw mut (*sss).full_card, hash);

        /* Hash abbreviated key */
        {
            let tmp: uint32;

            tmp = DatumGetUInt32(res) ^ (DatumGetUInt64(res) >> 32) as uint32;
            hash = abbrev_hash_uint32(tmp);
        }

        abbrev_add_hll(&raw mut (*sss).abbr_card, hash);

        /* Cache result, perhaps saving an expensive strxfrm() call next time */
        (*sss).cache_blob = true;
    }
    /* done: */

    /*
     * Byteswap on little-endian machines.
     *
     * This is needed so that ssup_datum_unsigned_cmp() (an unsigned integer
     * 3-way comparator) works correctly on all platforms.  If we didn't do
     * this, the comparator would have to call memcmp() with a pair of
     * pointers to the first byte of each abbreviated key, which is slower.
     */
    res = DatumBigEndianToNative(res);

    /* Don't leak memory here */
    if PointerGetDatum(authoritative) != original {
        pfree(authoritative as *mut c_void);
    }

    res
}

/*
 * Callback for estimating effectiveness of abbreviated key optimization, using
 * heuristic rules.  Returns value indicating if the abbreviation optimization
 * should be aborted, based on its projected effectiveness.
 */
unsafe extern "C" fn varstr_abbrev_abort(memtupcount: c_int, ssup: SortSupport) -> bool {
    pg_func!(varstr_abbrev_abort);
    let sss: *mut VarStringSortSupport = (*ssup).ssup_extra as *mut VarStringSortSupport;
    let mut abbrev_distinct: f64;
    let mut key_distinct: f64;

    Assert!((*ssup).abbreviate);

    /* Have a little patience */
    if memtupcount < 100 {
        return false;
    }

    abbrev_distinct = estimateHyperLogLog(&raw mut (*sss).abbr_card);
    key_distinct = estimateHyperLogLog(&raw mut (*sss).full_card);

    /*
     * Clamp cardinality estimates to at least one distinct value.  While
     * NULLs are generally disregarded, if only NULL values were seen so far,
     * that might misrepresent costs if we failed to clamp.
     */
    if abbrev_distinct < 1.0 {
        abbrev_distinct = 1.0;
    }

    if key_distinct < 1.0 {
        key_distinct = 1.0;
    }

    /*
     * In the worst case all abbreviated keys are identical, while at the same
     * time there are differences within full key strings not captured in
     * abbreviations.
     */
    if trace_sort {
        let norm_abbrev_card: f64 = abbrev_distinct / memtupcount as f64;

        elog!(
            LOG,
            "varstr_abbrev: abbrev_distinct after %d: %f (key_distinct: %f, norm_abbrev_card: %f, prop_card: %f)",
            memtupcount,
            abbrev_distinct,
            key_distinct,
            norm_abbrev_card,
            (*sss).prop_card
        );
    }

    /*
     * If the number of distinct abbreviated keys approximately matches the
     * number of distinct authoritative original keys, that's reason enough to
     * proceed.  We can win even with a very low cardinality set if most
     * tie-breakers only memcmp().  This is by far the most important
     * consideration.
     *
     * While comparisons that are resolved at the abbreviated key level are
     * considerably cheaper than tie-breakers resolved with memcmp(), both of
     * those two outcomes are so much cheaper than a full strcoll() once
     * sorting is underway that it doesn't seem worth it to weigh abbreviated
     * cardinality against the overall size of the set in order to more
     * accurately model costs.  Assume that an abbreviated comparison, and an
     * abbreviated comparison with a cheap memcmp()-based authoritative
     * resolution are equivalent.
     */
    if abbrev_distinct > key_distinct * (*sss).prop_card {
        /*
         * When we have exceeded 10,000 tuples, decay required cardinality
         * aggressively for next call.
         *
         * This is useful because the number of comparisons required on
         * average increases at a linearithmic rate, and at roughly 10,000
         * tuples that factor will start to dominate over the linear costs of
         * string transformation (this is a conservative estimate).  The decay
         * rate is chosen to be a little less aggressive than halving -- which
         * (since we're called at points at which memtupcount has doubled)
         * would never see the cost model actually abort past the first call
         * following a decay.  This decay rate is mostly a precaution against
         * a sudden, violent swing in how well abbreviated cardinality tracks
         * full key cardinality.  The decay also serves to prevent a marginal
         * case from being aborted too late, when too much has already been
         * invested in string transformation.
         *
         * It's possible for sets of several million distinct strings with
         * mere tens of thousands of distinct abbreviated keys to still
         * benefit very significantly.  This will generally occur provided
         * each abbreviated key is a proxy for a roughly uniform number of the
         * set's full keys. If it isn't so, we hope to catch that early and
         * abort.  If it isn't caught early, by the time the problem is
         * apparent it's probably not worth aborting.
         */
        if memtupcount > 10000 {
            (*sss).prop_card *= 0.65;
        }

        return false;
    }

    /*
     * Abort abbreviation strategy.
     *
     * The worst case, where all abbreviated keys are identical while all
     * original strings differ will typically only see a regression of about
     * 10% in execution time for small to medium sized lists of strings.
     * Whereas on modern CPUs where cache stalls are the dominant cost, we can
     * often expect very large improvements, particularly with sets of strings
     * of moderately high to high abbreviated cardinality.  There is little to
     * lose but much to gain, which our strategy reflects.
     */
    if trace_sort {
        elog!(
            LOG,
            "varstr_abbrev: aborted abbreviation at %d (abbrev_distinct: %f, key_distinct: %f, prop_card: %f)",
            memtupcount,
            abbrev_distinct,
            key_distinct,
            (*sss).prop_card
        );
    }

    true
}

/*
 * Generic equalimage support function for character type's operator classes.
 * Disables the use of deduplication with nondeterministic collations.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn btvarstrequalimage(fcinfo: FunctionCallInfo) -> Datum {
    #[cfg(NOT_USED)]
    let opcintype: Oid = PG_GETARG_OID(fcinfo, 0);
    let collid: Oid = PG_GET_COLLATION(fcinfo);
    let locale: pg_locale_t;

    check_collation_set(collid);

    locale = pg_newlocale_from_collation(collid);

    BoolGetDatum((*locale).deterministic)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_larger(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let arg2: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let result: *mut text;

    result = if text_cmp(arg1, arg2, PG_GET_COLLATION(fcinfo)) > 0 {
        arg1
    } else {
        arg2
    };

    PointerGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_smaller(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let arg2: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let result: *mut text;

    result = if text_cmp(arg1, arg2, PG_GET_COLLATION(fcinfo)) < 0 {
        arg1
    } else {
        arg2
    };

    PointerGetDatum(result)
}

/*
 * Cross-type comparison functions for types text and name.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nameeqtext(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Name = PG_GETARG_NAME(fcinfo, 0);
    let arg2: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let len1: usize = strlen(NameStr(arg1));
    let len2: usize = VARSIZE_ANY_EXHDR(arg2);
    let collid: Oid = PG_GET_COLLATION(fcinfo);
    let result: bool;

    check_collation_set(collid);

    if collid == C_COLLATION_OID as Oid {
        result = len1 == len2
            && memcmp(
                NameStr(arg1) as *const c_void,
                VARDATA_ANY(arg2) as *const c_void,
                len1,
            ) == 0;
    } else {
        result = varstr_cmp(
            NameStr(arg1),
            len1 as c_int,
            VARDATA_ANY(arg2),
            len2 as c_int,
            collid,
        ) == 0;
    }

    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn texteqname(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let arg2: Name = PG_GETARG_NAME(fcinfo, 1);
    let len1: usize = VARSIZE_ANY_EXHDR(arg1);
    let len2: usize = strlen(NameStr(arg2));
    let collid: Oid = PG_GET_COLLATION(fcinfo);
    let result: bool;

    check_collation_set(collid);

    if collid == C_COLLATION_OID as Oid {
        result = len1 == len2
            && memcmp(
                VARDATA_ANY(arg1) as *const c_void,
                NameStr(arg2) as *const c_void,
                len1,
            ) == 0;
    } else {
        result = varstr_cmp(
            VARDATA_ANY(arg1),
            len1 as c_int,
            NameStr(arg2),
            len2 as c_int,
            collid,
        ) == 0;
    }

    PG_FREE_IF_COPY(fcinfo, arg1, 0);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn namenetext(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Name = PG_GETARG_NAME(fcinfo, 0);
    let arg2: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let len1: usize = strlen(NameStr(arg1));
    let len2: usize = VARSIZE_ANY_EXHDR(arg2);
    let collid: Oid = PG_GET_COLLATION(fcinfo);
    let result: bool;

    check_collation_set(collid);

    if collid == C_COLLATION_OID as Oid {
        result = !(len1 == len2
            && memcmp(
                NameStr(arg1) as *const c_void,
                VARDATA_ANY(arg2) as *const c_void,
                len1,
            ) == 0);
    } else {
        result = !(varstr_cmp(
            NameStr(arg1),
            len1 as c_int,
            VARDATA_ANY(arg2),
            len2 as c_int,
            collid,
        ) == 0);
    }

    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn textnename(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let arg2: Name = PG_GETARG_NAME(fcinfo, 1);
    let len1: usize = VARSIZE_ANY_EXHDR(arg1);
    let len2: usize = strlen(NameStr(arg2));
    let collid: Oid = PG_GET_COLLATION(fcinfo);
    let result: bool;

    check_collation_set(collid);

    if collid == C_COLLATION_OID as Oid {
        result = !(len1 == len2
            && memcmp(
                VARDATA_ANY(arg1) as *const c_void,
                NameStr(arg2) as *const c_void,
                len1,
            ) == 0);
    } else {
        result = !(varstr_cmp(
            VARDATA_ANY(arg1),
            len1 as c_int,
            NameStr(arg2),
            len2 as c_int,
            collid,
        ) == 0);
    }

    PG_FREE_IF_COPY(fcinfo, arg1, 0);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btnametextcmp(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Name = PG_GETARG_NAME(fcinfo, 0);
    let arg2: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let result: int32;

    result = varstr_cmp(
        NameStr(arg1),
        strlen(NameStr(arg1)) as c_int,
        VARDATA_ANY(arg2),
        VARSIZE_ANY_EXHDR(arg2) as c_int,
        PG_GET_COLLATION(fcinfo),
    );

    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    Int32GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bttextnamecmp(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let arg2: Name = PG_GETARG_NAME(fcinfo, 1);
    let result: int32;

    result = varstr_cmp(
        VARDATA_ANY(arg1),
        VARSIZE_ANY_EXHDR(arg1) as c_int,
        NameStr(arg2),
        strlen(NameStr(arg2)) as c_int,
        PG_GET_COLLATION(fcinfo),
    );

    PG_FREE_IF_COPY(fcinfo, arg1, 0);

    Int32GetDatum(result)
}

/*
 * #define CmpCall(cmpfunc) \
 *     DatumGetInt32(DirectFunctionCall2Coll(cmpfunc, \
 *                                           PG_GET_COLLATION(), \
 *                                           PG_GETARG_DATUM(0), \
 *                                           PG_GETARG_DATUM(1)))
 *
 * fcinfo, which the macro uses implicitly, is passed explicitly.
 */
#[inline(always)]
unsafe fn CmpCall(fcinfo: FunctionCallInfo, cmpfunc: PGFunction) -> int32 {
    DatumGetInt32(DirectFunctionCall2Coll(
        cmpfunc,
        PG_GET_COLLATION(fcinfo),
        PG_GETARG_DATUM(fcinfo, 0),
        PG_GETARG_DATUM(fcinfo, 1),
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn namelttext(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(CmpCall(fcinfo, Some(btnametextcmp)) < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nameletext(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(CmpCall(fcinfo, Some(btnametextcmp)) <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn namegttext(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(CmpCall(fcinfo, Some(btnametextcmp)) > 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn namegetext(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(CmpCall(fcinfo, Some(btnametextcmp)) >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn textltname(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(CmpCall(fcinfo, Some(bttextnamecmp)) < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn textlename(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(CmpCall(fcinfo, Some(bttextnamecmp)) <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn textgtname(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(CmpCall(fcinfo, Some(bttextnamecmp)) > 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn textgename(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(CmpCall(fcinfo, Some(bttextnamecmp)) >= 0)
}

/* #undef CmpCall */

/*
 * The following operators support character-by-character comparison
 * of text datums, to allow building indexes suitable for LIKE clauses.
 * Note that the regular texteq/textne comparison operators, and regular
 * support functions 1 and 2 with "C" collation are assumed to be
 * compatible with these!
 */

unsafe fn internal_text_pattern_compare(arg1: *mut text, arg2: *mut text) -> c_int {
    let result: c_int;
    let len1: c_int;
    let len2: c_int;

    len1 = VARSIZE_ANY_EXHDR(arg1) as c_int;
    len2 = VARSIZE_ANY_EXHDR(arg2) as c_int;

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
pub unsafe extern "C" fn text_pattern_lt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let arg2: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let result: c_int;

    result = internal_text_pattern_compare(arg1, arg2);

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(result < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_pattern_le(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let arg2: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let result: c_int;

    result = internal_text_pattern_compare(arg1, arg2);

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(result <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_pattern_ge(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let arg2: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let result: c_int;

    result = internal_text_pattern_compare(arg1, arg2);

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(result >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_pattern_gt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let arg2: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let result: c_int;

    result = internal_text_pattern_compare(arg1, arg2);

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum(result > 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bttext_pattern_cmp(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let arg2: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let result: c_int;

    result = internal_text_pattern_compare(arg1, arg2);

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    Int32GetDatum(result as int32)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bttext_pattern_sortsupport(fcinfo: FunctionCallInfo) -> Datum {
    let ssup: SortSupport = PG_GETARG_POINTER(fcinfo, 0) as SortSupport;
    let oldcontext: MemoryContext;

    oldcontext = MemoryContextSwitchTo((*ssup).ssup_cxt);

    /* Use generic string SortSupport, forcing "C" collation */
    varstr_sortsupport(ssup, TEXTOID as Oid, C_COLLATION_OID as Oid);

    MemoryContextSwitchTo(oldcontext);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * text_name()
 * Converts a text type to a Name type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_name(fcinfo: FunctionCallInfo) -> Datum {
    let s: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let result: Name;
    let mut len: c_int;

    len = VARSIZE_ANY_EXHDR(s) as c_int;

    /* Truncate oversize input */
    if len >= NAMEDATALEN {
        len = pg_mbcliplen(VARDATA_ANY(s), len, NAMEDATALEN - 1);
    }

    /* We use palloc0 here to ensure result is zero-padded */
    result = palloc0(NAMEDATALEN as Size) as Name;
    memcpy(
        NameStr(result) as *mut c_void,
        VARDATA_ANY(s) as *const c_void,
        len as usize,
    );

    NameGetDatum(result)
}

/*
 * name_text()
 * Converts a Name type to a text type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn name_text(fcinfo: FunctionCallInfo) -> Datum {
    let s: Name = PG_GETARG_NAME(fcinfo, 0);

    PointerGetDatum(cstring_to_text(NameStr(s)))
}

/*
 * textToQualifiedNameList - convert a text object to list of names
 *
 * This implements the input parsing needed by nextval() and other
 * functions that take a text parameter representing a qualified name.
 * We split the name at dots, downcase if not double-quoted, and
 * truncate names if they're too long.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn textToQualifiedNameList(textval: *mut text) -> *mut List {
    pg_func!(textToQualifiedNameList);
    let rawname: *mut c_char;
    let mut result: *mut List = NIL;
    let mut namelist: *mut List = NIL;
    let mut l: *mut ListCell;

    /* Convert to C string (handles possible detoasting). */
    /* Note we rely on being able to modify rawname below. */
    rawname = text_to_cstring(textval);

    if !SplitIdentifierString(rawname, b'.' as c_char, &raw mut namelist) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_NAME),
            errmsg!("invalid name syntax")
        );
    }

    if namelist == NIL {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_NAME),
            errmsg!("invalid name syntax")
        );
    }

    foreach!(l, namelist, {
        let curname: *mut c_char = *lfirst(l) as *mut c_char;

        result = lappend(result, makeString(pstrdup(curname)) as *mut c_void);
    });

    pfree(rawname as *mut c_void);
    list_free(namelist);

    result
}

/*
 * scan_quoted_identifier - In-place scanner for quoted identifiers.
 *
 * *nextp should point to the opening double-quote character, and will be
 * updated to point just past the end.  *endp is set to the position of
 * the closing quote. The return value is the identifier, or NULL if the
 * matching close-quote cannot be found.
 *
 * If we find two consecutive double quote characters, that doesn't end the
 * identifier: instead, we collapse them into a double quote and include them
 * in the resulting token. Note that this requires overwriting the rest of the
 * string in place, including the portion beyond the final value of *nextp.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn scan_quoted_identifier(
    endp: *mut *mut c_char,
    nextp: *mut *mut c_char,
) -> *mut c_char {
    let token: *mut c_char = (*nextp).add(1);

    loop {
        *endp = strchr((*nextp).add(1), b'"' as c_int);
        if (*endp).is_null() {
            return null_mut(); /* mismatched quotes */
        }
        if *(*endp).add(1) != b'"' as c_char {
            break; /* found end of quoted identifier */
        }
        /* Collapse adjacent quotes into one quote, and look again */
        memmove(
            *endp as *mut c_void,
            (*endp).add(1) as *const c_void,
            strlen(*endp),
        );
        *nextp = *endp;
    }
    /* *endp now points at the terminating quote */
    *nextp = (*endp).add(1);

    token
}

/*
 * scan_identifier - In-place scanner for quoted or unquoted identifiers.
 *
 * On success, *endp is set to the position where the caller should write '\0'
 * to null-terminate the token, and *nextp is advanced past the token (and past
 * the closing quote, if any).  The return value is the token content, or NULL
 * if there is a syntax error (mismatched quotes or empty unquoted token).
 *
 * Unquoted identifiers are terminated by whitespace or the first occurrence
 * of the separator character. Additionally, if downcase_unquoted = true,
 * unquoted identifiers are downcased in place. See scan_quoted_identifier for
 * an additional way in which we modify the string in place.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn scan_identifier(
    endp: *mut *mut c_char,
    nextp: *mut *mut c_char,
    separator: c_char,
    downcase_unquoted: bool,
) -> *mut c_char {
    let token: *mut c_char;

    if **nextp == b'"' as c_char {
        return scan_quoted_identifier(endp, nextp);
    }

    /* Unquoted identifier --- extends to separator or whitespace */
    token = *nextp;

    while **nextp != 0 && **nextp != separator && !scanner_isspace(**nextp) {
        *nextp = (*nextp).add(1);
    }

    if *nextp == token {
        return null_mut(); /* empty token */
    }

    *endp = *nextp;

    if downcase_unquoted {
        /*
         * Downcase the identifier, using same code as main lexer does.
         *
         * XXX because we want to overwrite the input in-place, we cannot
         * support a downcasing transformation that increases the string
         * length.  This is not a problem given the current implementation of
         * downcase_truncate_identifier, but we'll probably have to do
         * something about this someday.
         */
        let len: c_int = (*endp).offset_from(token) as c_int;
        let downname: *mut c_char = downcase_truncate_identifier(token, len, false);

        Assert!(strlen(downname) <= len as usize);
        strncpy(token, downname, len as usize); /* strncpy is required here */
        pfree(downname as *mut c_void);
    }

    token
}

/*
 * SplitIdentifierString --- parse a string containing identifiers
 *
 * This is the guts of textToQualifiedNameList, and is exported for use in
 * other situations such as parsing GUC variables.  In the GUC case, it's
 * important to avoid memory leaks, so the API is designed to minimize the
 * amount of stuff that needs to be allocated and freed.
 *
 * Inputs:
 *	rawstring: the input string; must be overwritable!	On return, it's
 *			   been modified to contain the separated identifiers.
 *	separator: the separator punctuation expected between identifiers
 *			   (typically '.' or ',').  Whitespace may also appear around
 *			   identifiers.
 * Outputs:
 *	namelist: filled with a palloc'd list of pointers to identifiers within
 *			  rawstring.  Caller should list_free() this even on error return.
 *
 * Returns true if okay, false if there is a syntax error in the string.
 *
 * Note that an empty string is considered okay here, though not in
 * textToQualifiedNameList.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SplitIdentifierString(
    rawstring: *mut c_char,
    separator: c_char,
    namelist: *mut *mut List,
) -> bool {
    let mut nextp: *mut c_char = rawstring;
    let mut done: bool = false;

    *namelist = NIL;

    while scanner_isspace(*nextp) {
        nextp = nextp.add(1); /* skip leading whitespace */
    }

    if *nextp == b'\0' as c_char {
        return true; /* empty string represents empty list */
    }

    /* At the top of the loop, we are at start of a new identifier. */
    loop {
        let curname: *mut c_char;
        let mut endp: *mut c_char = null_mut();

        curname = scan_identifier(&raw mut endp, &raw mut nextp, separator, true);
        if curname.is_null() {
            return false; /* mismatched quotes or empty name */
        }

        while scanner_isspace(*nextp) {
            nextp = nextp.add(1); /* skip trailing whitespace */
        }

        if *nextp == separator {
            nextp = nextp.add(1);
            while scanner_isspace(*nextp) {
                nextp = nextp.add(1); /* skip leading whitespace for next */
            }
            /* we expect another name, so done remains false */
        } else if *nextp == b'\0' as c_char {
            done = true;
        } else {
            return false; /* invalid syntax */
        }

        /* Now safe to overwrite separator with a null */
        *endp = b'\0' as c_char;

        /* Truncate name if it's overlength */
        truncate_identifier(curname, strlen(curname) as c_int, false);

        /*
         * Finished isolating current name --- add it to list
         */
        *namelist = lappend(*namelist, curname as *mut c_void);

        /* Loop back if we didn't reach end of string */
        if done {
            break;
        }
    }

    true
}

/*
 * SplitDirectoriesString --- parse a string containing file/directory names
 *
 * This works fine on file names too; the function name is historical.
 *
 * This is similar to SplitIdentifierString, except that the parsing
 * rules are meant to handle pathnames instead of identifiers: there is
 * no downcasing, embedded spaces are allowed, the max length is MAXPGPATH-1,
 * and we apply canonicalize_path() to each extracted string.  Because of the
 * last, the returned strings are separately palloc'd rather than being
 * pointers into rawstring --- but we still scribble on rawstring.
 *
 * Inputs:
 *	rawstring: the input string; must be modifiable!
 *	separator: the separator punctuation expected between directories
 *			   (typically ',' or ';').  Whitespace may also appear around
 *			   directories.
 * Outputs:
 *	namelist: filled with a palloc'd list of directory names.
 *			  Caller should list_free_deep() this even on error return.
 *
 * Returns true if okay, false if there is a syntax error in the string.
 *
 * Note that an empty string is considered okay here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SplitDirectoriesString(
    rawstring: *mut c_char,
    separator: c_char,
    namelist: *mut *mut List,
) -> bool {
    let mut nextp: *mut c_char = rawstring;
    let mut done: bool = false;

    *namelist = NIL;

    while scanner_isspace(*nextp) {
        nextp = nextp.add(1); /* skip leading whitespace */
    }

    if *nextp == b'\0' as c_char {
        return true; /* empty string represents empty list */
    }

    /* At the top of the loop, we are at start of a new directory. */
    loop {
        let mut curname: *mut c_char;
        let mut endp: *mut c_char = null_mut();

        if *nextp == b'"' as c_char {
            /* Quoted name --- collapse quote-quote pairs */
            curname = scan_quoted_identifier(&raw mut endp, &raw mut nextp);
            if curname.is_null() {
                return false; /* mismatched quotes */
            }
        } else {
            /* Unquoted name --- extends to separator or end of string */
            endp = nextp;
            curname = endp;
            while *nextp != 0 && *nextp != separator {
                /* trailing whitespace should not be included in name */
                if !scanner_isspace(*nextp) {
                    endp = nextp.add(1);
                }
                nextp = nextp.add(1);
            }
            if curname == endp {
                return false; /* empty unquoted name not allowed */
            }
        }

        while scanner_isspace(*nextp) {
            nextp = nextp.add(1); /* skip trailing whitespace */
        }

        if *nextp == separator {
            nextp = nextp.add(1);
            while scanner_isspace(*nextp) {
                nextp = nextp.add(1); /* skip leading whitespace for next */
            }
            /* we expect another name, so done remains false */
        } else if *nextp == b'\0' as c_char {
            done = true;
        } else {
            return false; /* invalid syntax */
        }

        /* Now safe to overwrite separator with a null */
        *endp = b'\0' as c_char;

        /* Truncate path if it's overlength */
        if strlen(curname) >= MAXPGPATH as usize {
            *curname.add((MAXPGPATH - 1) as usize) = b'\0' as c_char;
        }

        /*
         * Finished isolating current name --- add it to list
         */
        curname = pstrdup(curname);
        canonicalize_path(curname);
        *namelist = lappend(*namelist, curname as *mut c_void);

        /* Loop back if we didn't reach end of string */
        if done {
            break;
        }
    }

    true
}

/*
 * SplitGUCList --- parse a string containing identifiers or file names
 *
 * This is used to split the value of a GUC_LIST_QUOTE GUC variable, without
 * presuming whether the elements will be taken as identifiers or file names.
 * We assume the input has already been through flatten_set_variable_args(),
 * so that we need never downcase (if appropriate, that was done already).
 * Nor do we ever truncate, since we don't know the correct max length.
 * We disallow embedded whitespace for simplicity (it shouldn't matter,
 * because any embedded whitespace should have led to double-quoting).
 * Otherwise the API is identical to SplitIdentifierString.
 *
 * XXX it's annoying to have so many copies of this string-splitting logic.
 * However, it's not clear that having one function with a bunch of option
 * flags would be much better.
 *
 * XXX there is a version of this function in src/fe_utils/string_utils.c.
 * Be sure to update that if you have to change this.
 *
 * Inputs:
 *	rawstring: the input string; must be overwritable!	On return, it's
 *			   been modified to contain the separated identifiers.
 *	separator: the separator punctuation expected between identifiers
 *			   (typically '.' or ',').  Whitespace may also appear around
 *			   identifiers.
 * Outputs:
 *	namelist: filled with a palloc'd list of pointers to identifiers within
 *			  rawstring.  Caller should list_free() this even on error return.
 *
 * Returns true if okay, false if there is a syntax error in the string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SplitGUCList(
    rawstring: *mut c_char,
    separator: c_char,
    namelist: *mut *mut List,
) -> bool {
    let mut nextp: *mut c_char = rawstring;
    let mut done: bool = false;

    *namelist = NIL;

    while scanner_isspace(*nextp) {
        nextp = nextp.add(1); /* skip leading whitespace */
    }

    if *nextp == b'\0' as c_char {
        return true; /* empty string represents empty list */
    }

    /* At the top of the loop, we are at start of a new identifier. */
    loop {
        let curname: *mut c_char;
        let mut endp: *mut c_char = null_mut();

        curname = scan_identifier(&raw mut endp, &raw mut nextp, separator, false);
        if curname.is_null() {
            return false; /* mismatched quotes or empty name */
        }

        while scanner_isspace(*nextp) {
            nextp = nextp.add(1); /* skip trailing whitespace */
        }

        if *nextp == separator {
            nextp = nextp.add(1);
            while scanner_isspace(*nextp) {
                nextp = nextp.add(1); /* skip leading whitespace for next */
            }
            /* we expect another name, so done remains false */
        } else if *nextp == b'\0' as c_char {
            done = true;
        } else {
            return false; /* invalid syntax */
        }

        /* Now safe to overwrite separator with a null */
        *endp = b'\0' as c_char;

        /*
         * Finished isolating current name --- add it to list
         */
        *namelist = lappend(*namelist, curname as *mut c_void);

        /* Loop back if we didn't reach end of string */
        if done {
            break;
        }
    }

    true
}

/*
 * appendStringInfoText
 *
 * Append a text to str.
 * Like appendStringInfoString(str, text_to_cstring(t)) but faster.
 */
unsafe fn appendStringInfoText(str: StringInfo, t: *const text) {
    appendBinaryStringInfo(
        str,
        VARDATA_ANY(t) as *const c_void,
        VARSIZE_ANY_EXHDR(t) as c_int,
    );
}

/*
 * replace_text
 * replace all occurrences of 'old_sub_str' in 'orig_str'
 * with 'new_sub_str' to form 'new_str'
 *
 * returns 'orig_str' if 'old_sub_str' == '' or 'orig_str' == ''
 * otherwise returns 'new_str'
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn replace_text(fcinfo: FunctionCallInfo) -> Datum {
    let src_text: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 0);
    let from_sub_text: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 1);
    let to_sub_text: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 2);
    let src_text_len: c_int;
    let from_sub_text_len: c_int;
    let mut state = text_position_state_new();
    let ret_text: *mut text;
    let mut chunk_len: c_int;
    let mut curr_ptr: *mut c_char;
    let mut start_ptr: *mut c_char;
    let mut str = MaybeUninit::<StringInfoData>::uninit();
    let mut found: bool;

    src_text_len = VARSIZE_ANY_EXHDR(src_text) as c_int;
    from_sub_text_len = VARSIZE_ANY_EXHDR(from_sub_text) as c_int;

    /* Return unmodified source string if empty source or pattern */
    if src_text_len < 1 || from_sub_text_len < 1 {
        return PointerGetDatum(src_text);
    }

    text_position_setup(
        src_text,
        from_sub_text,
        PG_GET_COLLATION(fcinfo),
        state.as_mut_ptr(),
    );

    found = text_position_next(state.as_mut_ptr());

    /* When the from_sub_text is not found, there is nothing to do. */
    if !found {
        text_position_cleanup(state.as_mut_ptr());
        return PointerGetDatum(src_text);
    }
    curr_ptr = text_position_get_match_ptr(state.as_mut_ptr());
    start_ptr = VARDATA_ANY(src_text);

    initStringInfo(str.as_mut_ptr());

    loop {
        CHECK_FOR_INTERRUPTS();

        /* copy the data skipped over by last text_position_next() */
        chunk_len = curr_ptr.offset_from(start_ptr) as c_int;
        appendBinaryStringInfo(str.as_mut_ptr(), start_ptr as *const c_void, chunk_len);

        appendStringInfoText(str.as_mut_ptr(), to_sub_text);

        start_ptr = curr_ptr.offset((*state.as_mut_ptr()).last_match_len as isize);

        found = text_position_next(state.as_mut_ptr());
        if found {
            curr_ptr = text_position_get_match_ptr(state.as_mut_ptr());
        }

        if !found {
            break;
        }
    }

    /* copy trailing data */
    chunk_len = (src_text as *mut c_char)
        .add(VARSIZE_ANY(src_text))
        .offset_from(start_ptr) as c_int;
    appendBinaryStringInfo(str.as_mut_ptr(), start_ptr as *const c_void, chunk_len);

    text_position_cleanup(state.as_mut_ptr());

    ret_text = cstring_to_text_with_len((*str.as_mut_ptr()).data, (*str.as_mut_ptr()).len);
    pfree((*str.as_mut_ptr()).data as *mut c_void);

    PointerGetDatum(ret_text)
}

/*
 * check_replace_text_has_escape
 *
 * Returns 0 if text contains no backslashes that need processing.
 * Returns 1 if text contains backslashes, but not regexp submatch specifiers.
 * Returns 2 if text contains regexp submatch specifiers (\1 .. \9).
 */
unsafe fn check_replace_text_has_escape(replace_text: *const text) -> c_int {
    let mut result: c_int = 0;
    let mut p: *const c_char = VARDATA_ANY(replace_text);
    let p_end: *const c_char = p.add(VARSIZE_ANY_EXHDR(replace_text));

    while p < p_end {
        /* Find next escape char, if any. */
        p = memchr(
            p as *const c_void,
            b'\\' as c_int,
            p_end.offset_from(p) as usize,
        ) as *const c_char;
        if p.is_null() {
            break;
        }
        p = p.add(1);
        /* Note: a backslash at the end doesn't require extra processing. */
        if p < p_end {
            if *p >= b'1' as c_char && *p <= b'9' as c_char {
                return 2; /* Found a submatch specifier, so done */
            }
            result = 1; /* Found some other sequence, keep looking */
            p = p.add(1);
        }
    }
    result
}

/*
 * appendStringInfoRegexpSubstr
 *
 * Append replace_text to str, substituting regexp back references for
 * \n escapes.  start_ptr is the start of the match in the source string,
 * at logical character position data_pos.
 */
unsafe fn appendStringInfoRegexpSubstr(
    str: StringInfo,
    replace_text: *mut text,
    pmatch: *mut regmatch_t,
    start_ptr: *mut c_char,
    data_pos: c_int,
) {
    let mut p: *const c_char = VARDATA_ANY(replace_text);
    let p_end: *const c_char = p.add(VARSIZE_ANY_EXHDR(replace_text));

    while p < p_end {
        let chunk_start: *const c_char = p;
        let so: c_int;
        let eo: c_int;

        /* Find next escape char, if any. */
        p = memchr(
            p as *const c_void,
            b'\\' as c_int,
            p_end.offset_from(p) as usize,
        ) as *const c_char;
        if p.is_null() {
            p = p_end;
        }

        /* Copy the text we just scanned over, if any. */
        if p > chunk_start {
            appendBinaryStringInfo(
                str,
                chunk_start as *const c_void,
                p.offset_from(chunk_start) as c_int,
            );
        }

        /* Done if at end of string, else advance over escape char. */
        if p >= p_end {
            break;
        }
        p = p.add(1);

        if p >= p_end {
            /* Escape at very end of input.  Treat same as unexpected char */
            appendStringInfoChar(str, b'\\' as c_char);
            break;
        }

        if *p >= b'1' as c_char && *p <= b'9' as c_char {
            /* Use the back reference of regexp. */
            let idx: c_int = *p as c_int - b'0' as c_int;

            so = (*pmatch.offset(idx as isize)).rm_so as c_int;
            eo = (*pmatch.offset(idx as isize)).rm_eo as c_int;
            p = p.add(1);
        } else if *p == b'&' as c_char {
            /* Use the entire matched string. */
            so = (*pmatch).rm_so as c_int;
            eo = (*pmatch).rm_eo as c_int;
            p = p.add(1);
        } else if *p == b'\\' as c_char {
            /* \\ means transfer one \ to output. */
            appendStringInfoChar(str, b'\\' as c_char);
            p = p.add(1);
            continue;
        } else {
            /*
             * If escape char is not followed by any expected char, just treat
             * it as ordinary data to copy.  (XXX would it be better to throw
             * an error?)
             */
            appendStringInfoChar(str, b'\\' as c_char);
            continue;
        }

        if so >= 0 && eo >= 0 {
            /*
             * Copy the text that is back reference of regexp.  Note so and eo
             * are counted in characters not bytes.
             */
            let mut chunk_start: *mut c_char;
            let chunk_len: c_int;

            Assert!(so >= data_pos);
            chunk_start = start_ptr;
            chunk_start = chunk_start
                .offset(charlen_to_bytelen(chunk_start, so.wrapping_sub(data_pos)) as isize);
            chunk_len = charlen_to_bytelen(chunk_start, eo.wrapping_sub(so));
            appendBinaryStringInfo(str, chunk_start as *const c_void, chunk_len);
        }
    }
}

/*
 * replace_text_regexp
 *
 * replace substring(s) in src_text that match pattern with replace_text.
 * The replace_text can contain backslash markers to substitute
 * (parts of) the matched text.
 *
 * cflags: regexp compile flags.
 * collation: collation to use.
 * search_start: the character (not byte) offset in src_text at which to
 * begin searching.
 * n: if 0, replace all matches; if > 0, replace only the N'th match.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn replace_text_regexp(
    src_text: *mut text,
    pattern_text: *mut text,
    replace_text: *mut text,
    mut cflags: c_int,
    collation: Oid,
    mut search_start: c_int,
    n: c_int,
) -> *mut text {
    pg_func!(replace_text_regexp);
    let ret_text: *mut text;
    let re: *mut regex_t;
    let src_text_len: c_int = VARSIZE_ANY_EXHDR(src_text) as c_int;
    let mut nmatches: c_int = 0;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let mut pmatch: [regmatch_t; 10] = [regmatch_t { rm_so: 0, rm_eo: 0 }; 10]; /* main match, plus \1 to \9 */
    let mut nmatch: c_int = (size_of::<[regmatch_t; 10]>() / size_of::<regmatch_t>()) as c_int; /* lengthof(pmatch) */
    let data: *mut pg_wchar;
    let data_len: usize;
    let mut data_pos: c_int;
    let mut start_ptr: *mut c_char;
    let escape_status: c_int;

    initStringInfo(buf.as_mut_ptr());

    /* Convert data string to wide characters. */
    data = palloc((src_text_len.wrapping_add(1) as usize).wrapping_mul(size_of::<pg_wchar>()))
        as *mut pg_wchar;
    data_len = pg_mb2wchar_with_len(VARDATA_ANY(src_text), data, src_text_len) as usize;

    /* Check whether replace_text has escapes, especially regexp submatches. */
    escape_status = check_replace_text_has_escape(replace_text);

    /* If no regexp submatches, we can use REG_NOSUB. */
    if escape_status < 2 {
        cflags |= REG_NOSUB;
        /* Also tell pg_regexec we only want the whole-match location. */
        nmatch = 1;
    }

    /* Prepare the regexp. */
    re = RE_compile_and_cache(pattern_text, cflags, collation);

    /* start_ptr points to the data_pos'th character of src_text */
    start_ptr = VARDATA_ANY(src_text);
    data_pos = 0;

    while search_start as usize <= data_len {
        let regexec_result: c_int;

        CHECK_FOR_INTERRUPTS();

        regexec_result = pg_regexec(
            re,
            data,
            data_len,
            search_start as usize,
            null_mut(), /* no details */
            nmatch as usize,
            pmatch.as_mut_ptr(),
            0,
        );

        if regexec_result == REG_NOMATCH {
            break;
        }

        if regexec_result != REG_OKAY {
            let mut errMsg: [c_char; 100] = [0; 100];

            pg_regerror(
                regexec_result,
                re,
                errMsg.as_mut_ptr(),
                size_of::<[c_char; 100]>(),
            );
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_REGULAR_EXPRESSION),
                errmsg!("regular expression failed: %s", errMsg.as_ptr())
            );
        }

        /*
         * Count matches, and decide whether to replace this match.
         */
        nmatches += 1;
        if n > 0 && nmatches != n {
            /*
             * No, so advance search_start, but not start_ptr/data_pos. (Thus,
             * we treat the matched text as if it weren't matched, and copy it
             * to the output later.)
             */
            search_start = pmatch[0].rm_eo as c_int;
            if pmatch[0].rm_so == pmatch[0].rm_eo {
                search_start = search_start.wrapping_add(1);
            }
            continue;
        }

        /*
         * Copy the text to the left of the match position.  Note we are given
         * character not byte indexes.
         */
        if pmatch[0].rm_so.wrapping_sub(data_pos as regoff_t) > 0 {
            let chunk_len: c_int;

            chunk_len = charlen_to_bytelen(
                start_ptr,
                pmatch[0].rm_so.wrapping_sub(data_pos as regoff_t) as c_int,
            );
            appendBinaryStringInfo(buf.as_mut_ptr(), start_ptr as *const c_void, chunk_len);

            /*
             * Advance start_ptr over that text, to avoid multiple rescans of
             * it if the replace_text contains multiple back-references.
             */
            start_ptr = start_ptr.offset(chunk_len as isize);
            data_pos = pmatch[0].rm_so as c_int;
        }

        /*
         * Copy the replace_text, processing escapes if any are present.
         */
        if escape_status > 0 {
            appendStringInfoRegexpSubstr(
                buf.as_mut_ptr(),
                replace_text,
                pmatch.as_mut_ptr(),
                start_ptr,
                data_pos,
            );
        } else {
            appendStringInfoText(buf.as_mut_ptr(), replace_text);
        }

        /* Advance start_ptr and data_pos over the matched text. */
        start_ptr = start_ptr.offset(charlen_to_bytelen(
            start_ptr,
            pmatch[0].rm_eo.wrapping_sub(data_pos as regoff_t) as c_int,
        ) as isize);
        data_pos = pmatch[0].rm_eo as c_int;

        /*
         * If we only want to replace one occurrence, we're done.
         */
        if n > 0 {
            break;
        }

        /*
         * Advance search position.  Normally we start the next search at the
         * end of the previous match; but if the match was of zero length, we
         * have to advance by one character, or we'd just find the same match
         * again.
         */
        search_start = data_pos;
        if pmatch[0].rm_so == pmatch[0].rm_eo {
            search_start = search_start.wrapping_add(1);
        }
    }

    /*
     * Copy the text to the right of the last match.
     */
    if (data_pos as usize) < data_len {
        let chunk_len: c_int;

        chunk_len = (src_text as *mut c_char)
            .add(VARSIZE_ANY(src_text))
            .offset_from(start_ptr) as c_int;
        appendBinaryStringInfo(buf.as_mut_ptr(), start_ptr as *const c_void, chunk_len);
    }

    ret_text = cstring_to_text_with_len((*buf.as_mut_ptr()).data, (*buf.as_mut_ptr()).len);
    pfree((*buf.as_mut_ptr()).data as *mut c_void);
    pfree(data as *mut c_void);

    ret_text
}

/*
 * split_part
 * parse input string based on provided field separator
 * return N'th item (1 based, negative counts from end)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn split_part(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(split_part);
    let inputstring: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 0);
    let fldsep: *mut text = PG_GETARG_TEXT_PP_fast(fcinfo, 1);
    let mut fldnum: c_int = PG_GETARG_INT32(fcinfo, 2);
    let inputstring_len: c_int;
    let fldsep_len: c_int;
    let mut state = text_position_state_new();
    let mut start_ptr: *mut c_char;
    let mut end_ptr: *mut c_char;
    let result_text: *mut text;
    let mut found: bool;

    /* field number is 1 based */
    if fldnum == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("field position must not be zero")
        );
    }

    inputstring_len = VARSIZE_ANY_EXHDR(inputstring) as c_int;
    fldsep_len = VARSIZE_ANY_EXHDR(fldsep) as c_int;

    /* return empty string for empty input string */
    if inputstring_len < 1 {
        return PointerGetDatum(cstring_to_text(c"".as_ptr()));
    }

    /* handle empty field separator */
    if fldsep_len < 1 {
        /* if first or last field, return input string, else empty string */
        if fldnum == 1 || fldnum == -1 {
            return PointerGetDatum(inputstring);
        } else {
            return PointerGetDatum(cstring_to_text(c"".as_ptr()));
        }
    }

    /* find the first field separator */
    text_position_setup(
        inputstring,
        fldsep,
        PG_GET_COLLATION(fcinfo),
        state.as_mut_ptr(),
    );

    found = text_position_next(state.as_mut_ptr());

    /* special case if fldsep not found at all */
    if !found {
        text_position_cleanup(state.as_mut_ptr());
        /* if first or last field, return input string, else empty string */
        if fldnum == 1 || fldnum == -1 {
            return PointerGetDatum(inputstring);
        } else {
            return PointerGetDatum(cstring_to_text(c"".as_ptr()));
        }
    }

    /*
     * take care of a negative field number (i.e. count from the right) by
     * converting to a positive field number; we need total number of fields
     */
    if fldnum < 0 {
        /* we found a fldsep, so there are at least two fields */
        let mut numfields: c_int = 2;

        while text_position_next(state.as_mut_ptr()) {
            numfields = numfields.wrapping_add(1);
        }

        /* special case of last field does not require an extra pass */
        if fldnum == -1 {
            start_ptr = text_position_get_match_ptr(state.as_mut_ptr())
                .offset((*state.as_mut_ptr()).last_match_len as isize);
            end_ptr = VARDATA_ANY(inputstring).offset(inputstring_len as isize);
            text_position_cleanup(state.as_mut_ptr());
            return PointerGetDatum(cstring_to_text_with_len(
                start_ptr,
                end_ptr.offset_from(start_ptr) as c_int,
            ));
        }

        /* else, convert fldnum to positive notation */
        fldnum = fldnum.wrapping_add(numfields.wrapping_add(1));

        /* if nonexistent field, return empty string */
        if fldnum <= 0 {
            text_position_cleanup(state.as_mut_ptr());
            return PointerGetDatum(cstring_to_text(c"".as_ptr()));
        }

        /* reset to pointing at first match, but now with positive fldnum */
        text_position_reset(state.as_mut_ptr());
        found = text_position_next(state.as_mut_ptr());
        Assert!(found);
    }

    /* identify bounds of first field */
    start_ptr = VARDATA_ANY(inputstring);
    end_ptr = text_position_get_match_ptr(state.as_mut_ptr());

    while found && {
        fldnum = fldnum.wrapping_sub(1);
        fldnum > 0
    } {
        /* identify bounds of next field */
        start_ptr = end_ptr.offset((*state.as_mut_ptr()).last_match_len as isize);
        found = text_position_next(state.as_mut_ptr());
        if found {
            end_ptr = text_position_get_match_ptr(state.as_mut_ptr());
        }
    }

    text_position_cleanup(state.as_mut_ptr());

    if fldnum > 0 {
        /* N'th field separator not found */
        /* if last field requested, return it, else empty string */
        if fldnum == 1 {
            let last_len: c_int = start_ptr.offset_from(VARDATA_ANY(inputstring)) as c_int;

            result_text =
                cstring_to_text_with_len(start_ptr, inputstring_len.wrapping_sub(last_len));
        } else {
            result_text = cstring_to_text(c"".as_ptr());
        }
    } else {
        /* non-last field requested */
        result_text = cstring_to_text_with_len(start_ptr, end_ptr.offset_from(start_ptr) as c_int);
    }

    PointerGetDatum(result_text)
}

/*
 * Convenience function to return true when two text params are equal.
 */
unsafe fn text_isequal(txt1: *mut text, txt2: *mut text, collid: Oid) -> bool {
    DatumGetBool(DirectFunctionCall2Coll(
        Some(texteq),
        collid,
        PointerGetDatum(txt1),
        PointerGetDatum(txt2),
    ))
}

/*
 * text_to_array
 * parse input string and return text array of elements,
 * based on provided field separator
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_to_array(fcinfo: FunctionCallInfo) -> Datum {
    let mut tstate = MaybeUninit::<SplitTextOutputData>::uninit();

    /* For array output, tstate should start as all zeroes */
    memset(
        tstate.as_mut_ptr() as *mut c_void,
        0,
        size_of::<SplitTextOutputData>(),
    );

    if !split_text(fcinfo, tstate.as_mut_ptr()) {
        PG_RETURN_NULL!(fcinfo);
    }

    /* PERF: the array built by split_text_direct_array() */
    if (*tstate.as_mut_ptr()).direct != 0 {
        return (*tstate.as_mut_ptr()).direct;
    }

    if (*tstate.as_mut_ptr()).astate.is_null() {
        return PointerGetDatum(construct_empty_array(TEXTOID as Oid));
    }

    makeArrayResult((*tstate.as_mut_ptr()).astate, CurrentMemoryContext)
}

/*
 * text_to_array_null
 * parse input string and return text array of elements,
 * based on provided field separator and null string
 *
 * This is a separate entry point only to prevent the regression tests from
 * complaining about different argument sets for the same internal function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_to_array_null(fcinfo: FunctionCallInfo) -> Datum {
    text_to_array(fcinfo)
}

/*
 * text_to_table
 * parse input string and return table of elements,
 * based on provided field separator
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_to_table(fcinfo: FunctionCallInfo) -> Datum {
    let rsi: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    let mut tstate = MaybeUninit::<SplitTextOutputData>::uninit();

    (*tstate.as_mut_ptr()).astate = null_mut();
    (*tstate.as_mut_ptr()).direct = 0;
    InitMaterializedSRF(fcinfo, MAT_SRF_USE_EXPECTED_DESC as uint32);
    (*tstate.as_mut_ptr()).tupstore = (*rsi).setResult;
    (*tstate.as_mut_ptr()).tupdesc = (*rsi).setDesc;

    let _ = split_text(fcinfo, tstate.as_mut_ptr());

    0 as Datum
}

/*
 * text_to_table_null
 * parse input string and return table of elements,
 * based on provided field separator and null string
 *
 * This is a separate entry point only to prevent the regression tests from
 * complaining about different argument sets for the same internal function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_to_table_null(fcinfo: FunctionCallInfo) -> Datum {
    text_to_table(fcinfo)
}

/*
 * Common code for text_to_array, text_to_array_null, text_to_table
 * and text_to_table_null functions.
 *
 * These are not strict so we have to test for null inputs explicitly.
 * Returns false if result is to be null, else returns true.
 *
 * Note that if the result is valid but empty (zero elements), we return
 * without changing *tstate --- caller must handle that case, too.
 */
unsafe fn split_text(fcinfo: FunctionCallInfo, tstate: *mut SplitTextOutputData) -> bool {
    let inputstring: *mut text;
    let fldsep: *mut text;
    let null_string: *mut text;
    let collation: Oid = PG_GET_COLLATION(fcinfo);
    let mut inputstring_len: c_int;
    let fldsep_len: c_int;
    let mut start_ptr: *mut c_char;
    let mut result_text: *mut text;

    /* when input string is NULL, then result is NULL too */
    if PG_ARGISNULL(fcinfo, 0) {
        return false;
    }

    inputstring = PG_GETARG_TEXT_PP_fast(fcinfo, 0);

    /* fldsep can be NULL */
    if !PG_ARGISNULL(fcinfo, 1) {
        fldsep = PG_GETARG_TEXT_PP_fast(fcinfo, 1);
    } else {
        fldsep = null_mut();
    }

    /* null_string can be NULL or omitted */
    if PG_NARGS(fcinfo) as c_int > 2 && !PG_ARGISNULL(fcinfo, 2) {
        null_string = PG_GETARG_TEXT_PP_fast(fcinfo, 2);
    } else {
        null_string = null_mut();
    }

    if !fldsep.is_null() {
        /*
         * Normal case with non-null fldsep.  Use the text_position machinery
         * to search for occurrences of fldsep.
         */
        let mut state = text_position_state_new();

        inputstring_len = VARSIZE_ANY_EXHDR(inputstring) as c_int;
        fldsep_len = VARSIZE_ANY_EXHDR(fldsep) as c_int;

        /* return empty set for empty input string */
        if inputstring_len < 1 {
            return true;
        }

        /* empty field separator: return input string as a one-element set */
        if fldsep_len < 1 {
            split_text_accum_result(tstate, inputstring, null_string, collation);
            return true;
        }

        text_position_setup(inputstring, fldsep, collation, state.as_mut_ptr());

        start_ptr = VARDATA_ANY(inputstring);

        /* PERF: see split_text_direct_array() */
        if (*tstate).tupstore.is_null()
            && null_string.is_null()
            && inputstring_len <= SPLIT_TEXT_DIRECT_MAX_LEN
        {
            (*tstate).direct = split_text_direct_array(inputstring, start_ptr, state.as_mut_ptr());
            text_position_cleanup(state.as_mut_ptr());
            return true;
        }

        /*
         * PERF: 19.0 builds each field with cstring_to_text_with_len(), a
         * fresh palloc(chunk_len + VARHDRSZ), and pfrees it after
         * split_text_accum_result(), which copies the value
         * (accumArrayResult() and tuplestore_putvalues() both copy it) and
         * keeps no pointer to it.  Here one buffer is reused for all fields,
         * replaced by a bigger one (pfree, then palloc) only when a field
         * needs more room, so each allocation made has a size 19.0 also
         * allocates and the largest live temporary is the same.
         */
        let mut fieldbuf: *mut text = null_mut();
        let mut fieldcap: c_int = 0;

        loop {
            let found: bool;
            let end_ptr: *mut c_char;
            let chunk_len: c_int;

            CHECK_FOR_INTERRUPTS();

            found = text_position_next(state.as_mut_ptr());
            if !found {
                /* fetch last field */
                chunk_len = (inputstring as *mut c_char)
                    .add(VARSIZE_ANY(inputstring))
                    .offset_from(start_ptr) as c_int;
                end_ptr = null_mut(); /* not used, but some compilers complain */
            } else {
                /* fetch non-last field */
                end_ptr = text_position_get_match_ptr(state.as_mut_ptr());
                chunk_len = end_ptr.offset_from(start_ptr) as c_int;
            }

            /* build a temp text datum to pass to split_text_accum_result */
            if fieldbuf.is_null() || chunk_len > fieldcap {
                if !fieldbuf.is_null() {
                    pfree(fieldbuf as *mut c_void);
                }
                fieldbuf = palloc(chunk_len.wrapping_add(VARHDRSZ) as Size) as *mut text;
                fieldcap = chunk_len;
            }
            result_text = fieldbuf;
            SET_VARSIZE(result_text, chunk_len.wrapping_add(VARHDRSZ) as Size);
            copy_bytes(VARDATA(result_text), start_ptr, chunk_len as usize);

            /* stash away this field */
            split_text_accum_result(tstate, result_text, null_string, collation);

            if !found {
                pfree(fieldbuf as *mut c_void);
                break;
            }

            start_ptr = end_ptr.offset((*state.as_mut_ptr()).last_match_len as isize);
        }

        text_position_cleanup(state.as_mut_ptr());
    } else {
        let end_ptr: *const c_char;

        /*
         * When fldsep is NULL, each character in the input string becomes a
         * separate element in the result set.  The separator is effectively
         * the space between characters.
         */
        inputstring_len = VARSIZE_ANY_EXHDR(inputstring) as c_int;

        start_ptr = VARDATA_ANY(inputstring);
        end_ptr = start_ptr.offset(inputstring_len as isize);

        while inputstring_len > 0 {
            let chunk_len: c_int = pg_mblen_range(start_ptr, end_ptr);

            CHECK_FOR_INTERRUPTS();

            /* build a temp text datum to pass to split_text_accum_result */
            result_text = cstring_to_text_with_len(start_ptr, chunk_len);

            /* stash away this field */
            split_text_accum_result(tstate, result_text, null_string, collation);

            pfree(result_text as *mut c_void);

            start_ptr = start_ptr.offset(chunk_len as isize);
            inputstring_len = inputstring_len.wrapping_sub(chunk_len);
        }
    }

    true
}

/*
 * PERF: split_text_direct_array() -
 *
 *	string_to_array() with a non-empty separator and no null string, for an
 *	input of at most SPLIT_TEXT_DIRECT_MAX_LEN bytes.  19.0 builds a text
 *	datum for each field, copies it into an ArrayBuildState (accumArrayResult
 *	in its own memory context) and has makeArrayResult() call
 *	construct_md_array(), which copies each element into the result.  The
 *	fields found are the same: the same text_position_next() calls, with
 *	CHECK_FOR_INTERRUPTS() before each, as in split_text().  The result is
 *	the array construct_md_array() makes from them, built in one step: no
 *	element is NULL, so dataoffset is 0 and the data start at
 *	ARR_OVERHEAD_NONULLS(1); ndim 1, element type text, dims[0] the number
 *	of fields, lower bound 1; each element is a 4-byte-header text (as
 *	cstring_to_text_with_len() makes it; PG_DETOAST_DATUM leaves it as is)
 *	padded to text's 'i' alignment, the padding zero (palloc0, as in
 *	construct_md_array()), in CurrentMemoryContext as makeArrayResult()
 *	puts it.  At least one field is always found, so the result is never
 *	the empty array.
 *
 *	The length bound keeps every error of 19.0's path out of reach: with
 *	at most 16 MB of input there are at most 16M + 1 fields, so neither
 *	accumArrayResult()'s Datum array (which fails at 64M elements) nor the
 *	array size (at most about 4 bytes per input byte) nor MaxArraySize can
 *	be exceeded on either path.  Longer inputs take 19.0's path.
 */
const SPLIT_TEXT_DIRECT_MAX_LEN: c_int = 16 * 1024 * 1024;

unsafe fn split_text_direct_array(
    inputstring: *mut text,
    mut start_ptr: *mut c_char,
    state: *mut TextPositionState,
) -> Datum {
    const NLOCAL: usize = 64;
    let mut local = MaybeUninit::<[[u32; 2]; NLOCAL]>::uninit();
    let local_ptr: *mut [u32; 2] = local.as_mut_ptr() as *mut [u32; 2];
    let mut fields: *mut [u32; 2] = local_ptr;
    let mut cap: usize = NLOCAL;
    let mut n: usize = 0;
    let base: *mut c_char = VARDATA_ANY(inputstring);
    let input_end: *mut c_char = (inputstring as *mut c_char).add(VARSIZE_ANY(inputstring));
    let mut datasz: usize = 0;

    loop {
        let found: bool;
        let chunk_len: usize;
        let mut end_ptr: *mut c_char = null_mut();

        CHECK_FOR_INTERRUPTS();

        found = text_position_next(state);
        if !found {
            chunk_len = input_end.offset_from(start_ptr) as usize;
        } else {
            end_ptr = text_position_get_match_ptr(state);
            chunk_len = end_ptr.offset_from(start_ptr) as usize;
        }

        if n == cap {
            let bigger: *mut [u32; 2] = palloc(cap * 2 * size_of::<[u32; 2]>()) as *mut [u32; 2];

            core::ptr::copy_nonoverlapping(fields, bigger, n);
            if fields != local_ptr {
                pfree(fields as *mut c_void);
            }
            fields = bigger;
            cap *= 2;
        }
        *fields.add(n) = [start_ptr.offset_from(base) as u32, chunk_len as u32];
        n += 1;
        datasz += INTALIGN(chunk_len + VARHDRSZ as usize);

        if !found {
            break;
        }
        start_ptr = end_ptr.offset((*state).last_match_len as isize);
    }

    let nbytes: usize = datasz + ARR_OVERHEAD_NONULLS(1);
    let result: *mut ArrayType = palloc0(nbytes) as *mut ArrayType;

    SET_VARSIZE(result, nbytes);
    (*result).ndim = 1;
    (*result).dataoffset = 0;
    (*result).elemtype = TEXTOID as Oid;
    *ARR_DIMS(result) = n as c_int;
    *ARR_LBOUND(result) = 1;

    let mut p: *mut c_char = ARR_DATA_PTR(result);
    for i in 0..n {
        let [off, len] = *fields.add(i);

        SET_VARSIZE(p, len as usize + VARHDRSZ as usize);
        copy_bytes(
            p.add(VARHDRSZ as usize),
            base.add(off as usize),
            len as usize,
        );
        p = p.add(INTALIGN(len as usize + VARHDRSZ as usize));
    }
    if fields != local_ptr {
        pfree(fields as *mut c_void);
    }
    PointerGetDatum(result)
}

/*
 * Add text item to result set (table or array).
 *
 * This is also responsible for checking to see if the item matches
 * the null_string, in which case we should emit NULL instead.
 */
unsafe fn split_text_accum_result(
    tstate: *mut SplitTextOutputData,
    field_value: *mut text,
    null_string: *mut text,
    collation: Oid,
) {
    let mut is_null: bool = false;

    if !null_string.is_null() && text_isequal(field_value, null_string, collation) {
        is_null = true;
    }

    if !(*tstate).tupstore.is_null() {
        let mut values: [Datum; 1] = [0; 1];
        let mut nulls: [bool; 1] = [false; 1];

        values[0] = PointerGetDatum(field_value);
        nulls[0] = is_null;

        tuplestore_putvalues(
            (*tstate).tupstore,
            (*tstate).tupdesc,
            values.as_mut_ptr(),
            nulls.as_mut_ptr(),
        );
    } else {
        (*tstate).astate = accumArrayResult(
            (*tstate).astate,
            PointerGetDatum(field_value),
            is_null,
            TEXTOID as Oid,
            CurrentMemoryContext,
        );
    }
}

/*
 * array_to_text
 * concatenate Cstring representation of input array elements
 * using provided field separator
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_to_text(fcinfo: FunctionCallInfo) -> Datum {
    let v: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let fldsep: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 1));

    PointerGetDatum(array_to_text_internal(fcinfo, v, fldsep, core::ptr::null()))
}

/*
 * array_to_text_null
 * concatenate Cstring representation of input array elements
 * using provided field separator and null string
 *
 * This version is not strict so we have to test for null inputs explicitly.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_to_text_null(fcinfo: FunctionCallInfo) -> Datum {
    let v: *mut ArrayType;
    let fldsep: *mut c_char;
    let null_string: *mut c_char;

    /* returns NULL when first or second parameter is NULL */
    if PG_ARGISNULL(fcinfo, 0) || PG_ARGISNULL(fcinfo, 1) {
        PG_RETURN_NULL!(fcinfo);
    }

    v = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    fldsep = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 1));

    /* NULL null string is passed through as a null pointer */
    if !PG_ARGISNULL(fcinfo, 2) {
        null_string = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 2));
    } else {
        null_string = null_mut();
    }

    PointerGetDatum(array_to_text_internal(fcinfo, v, fldsep, null_string))
}

/*
 * common code for array_to_text and array_to_text_null functions
 */
unsafe fn array_to_text_internal(
    fcinfo: FunctionCallInfo,
    v: *mut ArrayType,
    fldsep: *const c_char,
    null_string: *const c_char,
) -> *mut text {
    let result: *mut text;
    let nitems: c_int;
    let dims: *mut c_int;
    let ndims: c_int;
    let element_type: Oid;
    let typlen: c_int;
    let typbyval: bool;
    let typalign: c_char;
    let typalignby: uint8;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let mut printed: bool = false;
    let mut p: *mut c_char;
    let mut bitmap: *mut uint8;
    let mut bitmask: c_int;
    let mut i: c_int;
    let mut my_extra: *mut ArrayMetaState;

    ndims = ARR_NDIM(v);
    dims = ARR_DIMS(v);
    nitems = ArrayGetNItems(ndims, dims);

    /* if there are no elements, return an empty string */
    if nitems == 0 {
        return cstring_to_text_with_len(c"".as_ptr(), 0);
    }

    element_type = ARR_ELEMTYPE(v);
    initStringInfo(buf.as_mut_ptr());

    /*
     * We arrange to look up info about element type, including its output
     * conversion proc, only once per series of calls, assuming the element
     * type doesn't change underneath us.
     */
    my_extra = (*(*fcinfo).flinfo).fn_extra as *mut ArrayMetaState;
    if my_extra.is_null() {
        (*(*fcinfo).flinfo).fn_extra =
            MemoryContextAlloc((*(*fcinfo).flinfo).fn_mcxt, size_of::<ArrayMetaState>());
        my_extra = (*(*fcinfo).flinfo).fn_extra as *mut ArrayMetaState;
        (*my_extra).element_type = !element_type;
    }

    if (*my_extra).element_type != element_type {
        /*
         * Get info about element type, including its output conversion proc
         */
        get_type_io_data(
            element_type,
            IOFunc_output,
            &raw mut (*my_extra).typlen,
            &raw mut (*my_extra).typbyval,
            &raw mut (*my_extra).typalign,
            &raw mut (*my_extra).typdelim,
            &raw mut (*my_extra).typioparam,
            &raw mut (*my_extra).typiofunc,
        );
        fmgr_info_cxt(
            (*my_extra).typiofunc,
            &raw mut (*my_extra).proc_,
            (*(*fcinfo).flinfo).fn_mcxt,
        );
        (*my_extra).element_type = element_type;
    }
    typlen = (*my_extra).typlen as c_int;
    typbyval = (*my_extra).typbyval;
    typalign = (*my_extra).typalign;
    typalignby = typalign_to_alignby(typalign);

    p = ARR_DATA_PTR(v);
    bitmap = ARR_NULLBITMAP(v);
    bitmask = 1;

    i = 0;
    while i < nitems {
        let itemvalue: Datum;
        let value: *mut c_char;

        /* Get source element, checking for NULL */
        if !bitmap.is_null() && (*bitmap as c_int & bitmask) == 0 {
            /* if null_string is NULL, we just ignore null elements */
            if !null_string.is_null() {
                if printed {
                    appendStringInfo!(buf.as_mut_ptr(), "%s%s", fldsep, null_string);
                } else {
                    appendStringInfoString(buf.as_mut_ptr(), null_string);
                }
                printed = true;
            }
        } else {
            itemvalue = fetch_att(p, typbyval, typlen);

            value = OutputFunctionCall(&raw mut (*my_extra).proc_, itemvalue);

            if printed {
                appendStringInfo!(buf.as_mut_ptr(), "%s%s", fldsep, value);
            } else {
                appendStringInfoString(buf.as_mut_ptr(), value);
            }
            printed = true;

            /*
             * The C passes the char pointer as the macros' cur_offset; its
             * address is computed with here and put back with with_addr.
             */
            p = p.with_addr(att_addlength_pointer(p.addr(), typlen, p));
            p = p.with_addr(att_nominal_alignby(p.addr(), typalignby as usize));
        }

        /* advance bitmap pointer if any */
        if !bitmap.is_null() {
            bitmask <<= 1;
            if bitmask == 0x100 {
                bitmap = bitmap.add(1);
                bitmask = 1;
            }
        }
        i += 1;
    }

    result = cstring_to_text_with_len((*buf.as_mut_ptr()).data, (*buf.as_mut_ptr()).len);
    pfree((*buf.as_mut_ptr()).data as *mut c_void);

    result
}

/*
 * Workhorse for to_bin, to_oct, and to_hex.  Note that base must be > 1 and <=
 * 16.
 */
#[inline]
unsafe fn convert_to_base(mut value: uint64, base: c_int) -> *mut text {
    let digits: *const c_char = c"0123456789abcdef".as_ptr();

    /* We size the buffer for to_bin's longest possible return value. */
    let mut buf: [c_char; size_of::<uint64>() * BITS_PER_BYTE as usize] =
        [0; size_of::<uint64>() * BITS_PER_BYTE as usize];
    let end: *mut c_char = buf.as_mut_ptr().add(size_of::<
        [c_char; size_of::<uint64>() * BITS_PER_BYTE as usize],
    >());
    let mut ptr: *mut c_char = end;

    Assert!(base > 1);
    Assert!(base <= 16);

    loop {
        ptr = ptr.sub(1);
        *ptr = *digits.add((value % base as uint64) as usize);
        value /= base as uint64;
        if !(ptr > buf.as_mut_ptr() && value != 0) {
            break;
        }
    }

    cstring_to_text_with_len(ptr, end.offset_from(ptr) as c_int)
}

/*
 * Convert an integer to a string containing a base-2 (binary) representation
 * of the number.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_bin32(fcinfo: FunctionCallInfo) -> Datum {
    let value: uint64 = PG_GETARG_INT32(fcinfo, 0) as uint32 as uint64;

    PointerGetDatum(convert_to_base(value, 2))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_bin64(fcinfo: FunctionCallInfo) -> Datum {
    let value: uint64 = PG_GETARG_INT64(fcinfo, 0) as uint64;

    PointerGetDatum(convert_to_base(value, 2))
}

/*
 * Convert an integer to a string containing a base-8 (oct) representation of
 * the number.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_oct32(fcinfo: FunctionCallInfo) -> Datum {
    let value: uint64 = PG_GETARG_INT32(fcinfo, 0) as uint32 as uint64;

    PointerGetDatum(convert_to_base(value, 8))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_oct64(fcinfo: FunctionCallInfo) -> Datum {
    let value: uint64 = PG_GETARG_INT64(fcinfo, 0) as uint64;

    PointerGetDatum(convert_to_base(value, 8))
}

/*
 * Convert an integer to a string containing a base-16 (hex) representation of
 * the number.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_hex32(fcinfo: FunctionCallInfo) -> Datum {
    let value: uint64 = PG_GETARG_INT32(fcinfo, 0) as uint32 as uint64;

    PointerGetDatum(convert_to_base(value, 16))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_hex64(fcinfo: FunctionCallInfo) -> Datum {
    let value: uint64 = PG_GETARG_INT64(fcinfo, 0) as uint64;

    PointerGetDatum(convert_to_base(value, 16))
}

/*
 * Return the size of a datum, possibly compressed
 *
 * Works on any data type
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_column_size(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_column_size);
    let value: Datum = PG_GETARG_DATUM(fcinfo, 0);
    let result: int32;
    let typlen: c_int;

    /* On first call, get the input type's typlen, and save at *fn_extra */
    if (*(*fcinfo).flinfo).fn_extra.is_null() {
        /* Lookup the datatype of the supplied argument */
        let argtypeid: Oid = get_fn_expr_argtype((*fcinfo).flinfo, 0);

        typlen = get_typlen(argtypeid) as c_int;
        if typlen == 0 {
            /* should not happen */
            elog!(ERROR, "cache lookup failed for type %u", argtypeid);
        }

        (*(*fcinfo).flinfo).fn_extra =
            MemoryContextAlloc((*(*fcinfo).flinfo).fn_mcxt, size_of::<c_int>());
        *((*(*fcinfo).flinfo).fn_extra as *mut c_int) = typlen;
    } else {
        typlen = *((*(*fcinfo).flinfo).fn_extra as *mut c_int);
    }

    if typlen == -1 {
        /* varlena type, possibly toasted */
        result = toast_datum_size(value) as int32;
    } else if typlen == -2 {
        /* cstring */
        result = strlen(DatumGetCString(value)).wrapping_add(1) as int32;
    } else {
        /* ordinary fixed-width type */
        result = typlen;
    }

    Int32GetDatum(result)
}

/*
 * Return the compression method stored in the compressed attribute.  Return
 * NULL for non varlena type or uncompressed data.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_column_compression(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_column_compression);
    let typlen: c_int;
    let result: *mut c_char;
    let cmid: ToastCompressionId;

    /* On first call, get the input type's typlen, and save at *fn_extra */
    if (*(*fcinfo).flinfo).fn_extra.is_null() {
        /* Lookup the datatype of the supplied argument */
        let argtypeid: Oid = get_fn_expr_argtype((*fcinfo).flinfo, 0);

        typlen = get_typlen(argtypeid) as c_int;
        if typlen == 0 {
            /* should not happen */
            elog!(ERROR, "cache lookup failed for type %u", argtypeid);
        }

        (*(*fcinfo).flinfo).fn_extra =
            MemoryContextAlloc((*(*fcinfo).flinfo).fn_mcxt, size_of::<c_int>());
        *((*(*fcinfo).flinfo).fn_extra as *mut c_int) = typlen;
    } else {
        typlen = *((*(*fcinfo).flinfo).fn_extra as *mut c_int);
    }

    if typlen != -1 {
        PG_RETURN_NULL!(fcinfo);
    }

    /* get the compression method id stored in the compressed varlena */
    cmid = toast_get_compression_id(DatumGetPointer(PG_GETARG_DATUM(fcinfo, 0)) as *mut varlena);
    if cmid == TOAST_INVALID_COMPRESSION_ID {
        PG_RETURN_NULL!(fcinfo);
    }

    /* convert compression method id to compression method name */
    match cmid {
        TOAST_PGLZ_COMPRESSION_ID => {
            result = c"pglz".as_ptr().cast_mut();
        }
        TOAST_LZ4_COMPRESSION_ID => {
            result = c"lz4".as_ptr().cast_mut();
        }
        _ => {
            elog!(ERROR, "invalid compression method id %d", cmid as c_int);
        }
    }

    PointerGetDatum(cstring_to_text(result))
}

/*
 * Return the chunk_id of the on-disk TOASTed value.  Return NULL if the value
 * is un-TOASTed or not on-disk.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_column_toast_chunk_id(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_column_toast_chunk_id);
    let typlen: c_int;
    let attr: *mut varlena;
    let mut toast_pointer = MaybeUninit::<varatt_external>::uninit();

    /* On first call, get the input type's typlen, and save at *fn_extra */
    if (*(*fcinfo).flinfo).fn_extra.is_null() {
        /* Lookup the datatype of the supplied argument */
        let argtypeid: Oid = get_fn_expr_argtype((*fcinfo).flinfo, 0);

        typlen = get_typlen(argtypeid) as c_int;
        if typlen == 0 {
            /* should not happen */
            elog!(ERROR, "cache lookup failed for type %u", argtypeid);
        }

        (*(*fcinfo).flinfo).fn_extra =
            MemoryContextAlloc((*(*fcinfo).flinfo).fn_mcxt, size_of::<c_int>());
        *((*(*fcinfo).flinfo).fn_extra as *mut c_int) = typlen;
    } else {
        typlen = *((*(*fcinfo).flinfo).fn_extra as *mut c_int);
    }

    if typlen != -1 {
        PG_RETURN_NULL!(fcinfo);
    }

    attr = DatumGetPointer(PG_GETARG_DATUM(fcinfo, 0)) as *mut varlena;

    if !VARATT_IS_EXTERNAL_ONDISK(attr) {
        PG_RETURN_NULL!(fcinfo);
    }

    VARATT_EXTERNAL_GET_POINTER(toast_pointer.as_mut_ptr(), attr);

    ObjectIdGetDatum((*toast_pointer.as_ptr()).va_valueid)
}

/*
 * string_agg - Concatenates values and returns string.
 *
 * Syntax: string_agg(value text, delimiter text) RETURNS text
 *
 * Note: Any NULL values are ignored. The first-call delimiter isn't
 * actually used at all, and on subsequent calls the delimiter precedes
 * the associated value.
 */

/* subroutine to initialize state */
unsafe fn makeStringAggState(fcinfo: FunctionCallInfo) -> StringInfo {
    pg_func!(makeStringAggState);
    let state: StringInfo;
    /* uninitialized in the C; Rust needs a value before &raw mut */
    let mut aggcontext: MemoryContext = null_mut();
    let oldcontext: MemoryContext;

    if AggCheckCallContext(fcinfo, &raw mut aggcontext) == 0 {
        /* cannot be called directly because of internal-type argument */
        elog!(ERROR, "string_agg_transfn called in non-aggregate context");
    }

    /*
     * Create state in aggregate context.  It'll stay there across subsequent
     * calls.
     */
    oldcontext = MemoryContextSwitchTo(aggcontext);
    state = makeStringInfo();
    MemoryContextSwitchTo(oldcontext);

    state
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn string_agg_transfn(fcinfo: FunctionCallInfo) -> Datum {
    let mut state: StringInfo;

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as StringInfo
    };

    /* Append the value unless null, preceding it with the delimiter. */
    if !PG_ARGISNULL(fcinfo, 1) {
        let value: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
        let mut isfirst: bool = false;

        /*
         * You might think we can just throw away the first delimiter, however
         * we must keep it as we may be a parallel worker doing partial
         * aggregation building a state to send to the main process.  We need
         * to keep the delimiter of every aggregation so that the combine
         * function can properly join up the strings of two separately
         * partially aggregated results.  The first delimiter is only stripped
         * off in the final function.  To know how much to strip off the front
         * of the string, we store the length of the first delimiter in the
         * StringInfo's cursor field, which we don't otherwise need here.
         */
        if state.is_null() {
            state = makeStringAggState(fcinfo);
            isfirst = true;
        }

        if !PG_ARGISNULL(fcinfo, 2) {
            let delim: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);

            appendStringInfoText(state, delim);
            if isfirst {
                (*state).cursor = VARSIZE_ANY_EXHDR(delim) as c_int;
            }
        }

        appendStringInfoText(state, value);
    }

    /*
     * The transition type for string_agg() is declared to be "internal",
     * which is a pass-by-value type the same size as a pointer.
     */
    if !state.is_null() {
        return PointerGetDatum(state);
    }
    PG_RETURN_NULL!(fcinfo);
}

/*
 * string_agg_combine
 *		Aggregate combine function for string_agg(text) and string_agg(bytea)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn string_agg_combine(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(string_agg_combine);
    let mut state1: StringInfo;
    let state2: StringInfo;
    /* uninitialized in the C; Rust needs a value before &raw mut */
    let mut agg_context: MemoryContext = null_mut();

    if AggCheckCallContext(fcinfo, &raw mut agg_context) == 0 {
        elog!(ERROR, "aggregate function called in non-aggregate context");
    }

    state1 = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as StringInfo
    };
    state2 = if PG_ARGISNULL(fcinfo, 1) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 1) as StringInfo
    };

    if state2.is_null() {
        /*
         * NULL state2 is easy, just return state1, which we know is already
         * in the agg_context
         */
        if state1.is_null() {
            PG_RETURN_NULL!(fcinfo);
        }
        return PointerGetDatum(state1);
    }

    if state1.is_null() {
        /* We must copy state2's data into the agg_context */
        let old_context: MemoryContext;

        old_context = MemoryContextSwitchTo(agg_context);
        state1 = makeStringAggState(fcinfo);
        appendBinaryStringInfo(state1, (*state2).data as *const c_void, (*state2).len);
        (*state1).cursor = (*state2).cursor;
        MemoryContextSwitchTo(old_context);
    } else if (*state2).len > 0 {
        /* Combine ... state1->cursor does not change in this case */
        appendBinaryStringInfo(state1, (*state2).data as *const c_void, (*state2).len);
    }

    PointerGetDatum(state1)
}

/*
 * string_agg_serialize
 *		Aggregate serialize function for string_agg(text) and string_agg(bytea)
 *
 * This is strict, so we need not handle NULL input
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn string_agg_serialize(fcinfo: FunctionCallInfo) -> Datum {
    let state: StringInfo;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let result: *mut bytea;

    /* cannot be called directly because of internal-type argument */
    Assert!(AggCheckCallContext(fcinfo, null_mut()) != 0);

    state = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;

    pq_begintypsend(buf.as_mut_ptr());

    /* cursor */
    pq_sendint(buf.as_mut_ptr(), (*state).cursor as uint32, 4);

    /* data */
    pq_sendbytes(
        buf.as_mut_ptr(),
        (*state).data as *const c_void,
        (*state).len,
    );

    result = pq_endtypsend(buf.as_mut_ptr());

    PointerGetDatum(result)
}

/*
 * string_agg_deserialize
 *		Aggregate deserial function for string_agg(text) and string_agg(bytea)
 *
 * This is strict, so we need not handle NULL input
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn string_agg_deserialize(fcinfo: FunctionCallInfo) -> Datum {
    let sstate: *mut bytea;
    let result: StringInfo;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let data: *mut c_char;
    let datalen: c_int;

    /* cannot be called directly because of internal-type argument */
    Assert!(AggCheckCallContext(fcinfo, null_mut()) != 0);

    sstate = PG_GETARG_BYTEA_PP(fcinfo, 0);

    /*
     * Initialize a StringInfo so that we can "receive" it using the standard
     * recv-function infrastructure.
     */
    initReadOnlyStringInfo(
        buf.as_mut_ptr(),
        VARDATA_ANY(sstate),
        VARSIZE_ANY_EXHDR(sstate) as c_int,
    );

    result = makeStringAggState(fcinfo);

    /* cursor */
    (*result).cursor = pq_getmsgint(buf.as_mut_ptr(), 4) as c_int;

    /* data */
    /* size_t - int is computed in size_t, then converted to int */
    datalen = VARSIZE_ANY_EXHDR(sstate).wrapping_sub(4) as c_int;
    data = pq_getmsgbytes(buf.as_mut_ptr(), datalen) as *mut c_char;
    appendBinaryStringInfo(result, data as *const c_void, datalen);

    pq_getmsgend(buf.as_mut_ptr());

    PointerGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn string_agg_finalfn(fcinfo: FunctionCallInfo) -> Datum {
    let state: StringInfo;

    /* cannot be called directly because of internal-type argument */
    Assert!(AggCheckCallContext(fcinfo, null_mut()) != 0);

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as StringInfo
    };

    if !state.is_null() {
        /* As per comment in transfn, strip data before the cursor position */
        PointerGetDatum(cstring_to_text_with_len(
            (*state).data.offset((*state).cursor as isize),
            (*state).len.wrapping_sub((*state).cursor),
        ))
    } else {
        PG_RETURN_NULL!(fcinfo);
    }
}

/*
 * Prepare cache with fmgr info for the output functions of the datatypes of
 * the arguments of a concat-like function, beginning with argument "argidx".
 * (Arguments before that will have corresponding slots in the resulting
 * FmgrInfo array, but we don't fill those slots.)
 */
unsafe fn build_concat_foutcache(fcinfo: FunctionCallInfo, argidx: c_int) -> *mut FmgrInfo {
    pg_func!(build_concat_foutcache);
    let foutcache: *mut FmgrInfo;
    let mut i: c_int;

    /* We keep the info in fn_mcxt so it survives across calls */
    /* short * size_t: the short is converted to size_t */
    foutcache = MemoryContextAlloc(
        (*(*fcinfo).flinfo).fn_mcxt,
        (PG_NARGS(fcinfo) as Size).wrapping_mul(size_of::<FmgrInfo>()),
    ) as *mut FmgrInfo;

    i = argidx;
    while i < PG_NARGS(fcinfo) as c_int {
        let valtype: Oid;
        /* filled in by getTypeOutputInfo(); zero for Rust */
        let mut typOutput: Oid = 0;
        let mut typIsVarlena: bool = false;

        valtype = get_fn_expr_argtype((*fcinfo).flinfo, i);
        if !OidIsValid(valtype) {
            elog!(ERROR, "could not determine data type of concat() input");
        }

        getTypeOutputInfo(valtype, &raw mut typOutput, &raw mut typIsVarlena);
        fmgr_info_cxt(
            typOutput,
            foutcache.offset(i as isize),
            (*(*fcinfo).flinfo).fn_mcxt,
        );
        i += 1;
    }

    (*(*fcinfo).flinfo).fn_extra = foutcache as *mut c_void;

    foutcache
}

/*
 * Implementation of both concat() and concat_ws().
 *
 * sepstr is the separator string to place between values.
 * argidx identifies the first argument to concatenate (counting from zero);
 * note that this must be constant across any one series of calls.
 *
 * Returns NULL if result should be NULL, else text value.
 */
unsafe fn concat_internal(
    sepstr: *const c_char,
    argidx: c_int,
    fcinfo: FunctionCallInfo,
) -> *mut text {
    let result: *mut text;
    let mut str = MaybeUninit::<StringInfoData>::uninit();
    let mut foutcache: *mut FmgrInfo;
    let mut first_arg: bool = true;
    let mut i: c_int;

    /*
     * concat(VARIADIC some-array) is essentially equivalent to
     * array_to_text(), ie concat the array elements with the given separator.
     * So we just pass the case off to that code.
     */
    if get_fn_expr_variadic((*fcinfo).flinfo) {
        let arr: *mut ArrayType;

        /* Should have just the one argument */
        Assert!(argidx == PG_NARGS(fcinfo) as c_int - 1);

        /* concat(VARIADIC NULL) is defined as NULL */
        if PG_ARGISNULL(fcinfo, argidx as usize) {
            return null_mut();
        }

        /*
         * Non-null argument had better be an array.  We assume that any call
         * context that could let get_fn_expr_variadic return true will have
         * checked that a VARIADIC-labeled parameter actually is an array.  So
         * it should be okay to just Assert that it's an array rather than
         * doing a full-fledged error check.
         */
        Assert!(OidIsValid(get_base_element_type(get_fn_expr_argtype(
            (*fcinfo).flinfo,
            argidx
        ))));

        /* OK, safe to fetch the array value */
        arr = PG_GETARG_ARRAYTYPE_P(fcinfo, argidx as usize);

        /*
         * And serialize the array.  We tell array_to_text to ignore null
         * elements, which matches the behavior of the loop below.
         */
        return array_to_text_internal(fcinfo, arr, sepstr, core::ptr::null());
    }

    /* Normal case without explicit VARIADIC marker */
    initStringInfo(str.as_mut_ptr());

    /* Get output function info, building it if first time through */
    foutcache = (*(*fcinfo).flinfo).fn_extra as *mut FmgrInfo;
    if foutcache.is_null() {
        foutcache = build_concat_foutcache(fcinfo, argidx);
    }

    i = argidx;
    while i < PG_NARGS(fcinfo) as c_int {
        if !PG_ARGISNULL(fcinfo, i as usize) {
            let value: Datum = PG_GETARG_DATUM(fcinfo, i as usize);

            /* add separator if appropriate */
            if first_arg {
                first_arg = false;
            } else {
                appendStringInfoString(str.as_mut_ptr(), sepstr);
            }

            /* call the appropriate type output function, append the result */
            appendStringInfoString(
                str.as_mut_ptr(),
                OutputFunctionCall(foutcache.offset(i as isize), value),
            );
        }
        i += 1;
    }

    result = cstring_to_text_with_len((*str.as_ptr()).data, (*str.as_ptr()).len);
    pfree((*str.as_ptr()).data as *mut c_void);

    result
}

/*
 * Concatenate all arguments. NULL arguments are ignored.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_concat(fcinfo: FunctionCallInfo) -> Datum {
    let result: *mut text;

    result = concat_internal(c"".as_ptr(), 0, fcinfo);
    if result.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }
    PointerGetDatum(result)
}

/*
 * Concatenate all but first argument value with separators. The first
 * parameter is used as the separator. NULL arguments are ignored.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_concat_ws(fcinfo: FunctionCallInfo) -> Datum {
    let sep: *mut c_char;
    let result: *mut text;

    /* return NULL when separator is NULL */
    if PG_ARGISNULL(fcinfo, 0) {
        PG_RETURN_NULL!(fcinfo);
    }
    sep = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));

    result = concat_internal(sep, 1, fcinfo);
    if result.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }
    PointerGetDatum(result)
}

/*
 * Return first n characters in the string. When n is negative,
 * return all but last |n| characters.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_left(fcinfo: FunctionCallInfo) -> Datum {
    let mut n: c_int = PG_GETARG_INT32(fcinfo, 1);

    if n < 0 {
        let str: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
        let p: *const c_char = VARDATA_ANY(str);
        let len: c_int = VARSIZE_ANY_EXHDR(str) as c_int;
        let rlen: c_int;

        n = pg_mbstrlen_with_len(p, len).wrapping_add(n);
        rlen = pg_mbcharcliplen(p, len, n);
        PointerGetDatum(cstring_to_text_with_len(p, rlen))
    } else {
        PointerGetDatum(text_substring(PG_GETARG_DATUM(fcinfo, 0), 1, n, false))
    }
}

/*
 * Return last n characters in the string. When n is negative,
 * return all but first |n| characters.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_right(fcinfo: FunctionCallInfo) -> Datum {
    let str: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let p: *const c_char = VARDATA_ANY(str);
    let len: c_int = VARSIZE_ANY_EXHDR(str) as c_int;
    let mut n: c_int = PG_GETARG_INT32(fcinfo, 1);
    let off: c_int;

    if n < 0 {
        /*
         * Negating PG_INT32_MIN would overflow, so clamp instead.  Any n
         * whose absolute value is at least the string's length skips the
         * whole string, and len can't exceed PG_INT32_MAX, so this is
         * equivalent.
         */
        if unlikely(n == PG_INT32_MIN) {
            n = PG_INT32_MAX;
        } else {
            n = -n;
        }
    } else {
        n = pg_mbstrlen_with_len(p, len).wrapping_sub(n);
    }
    off = pg_mbcharcliplen(p, len, n);

    PointerGetDatum(cstring_to_text_with_len(
        p.offset(off as isize),
        len.wrapping_sub(off),
    ))
}

/*
 * Return reversed string
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_reverse(fcinfo: FunctionCallInfo) -> Datum {
    let str: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let mut p: *const c_char = VARDATA_ANY(str);
    let len: c_int = VARSIZE_ANY_EXHDR(str) as c_int;
    let endp: *const c_char = p.offset(len as isize);
    let result: *mut text;
    let mut dst: *mut c_char;

    /* int + int, converted to Size for palloc() and SET_VARSIZE() */
    result = palloc(len.wrapping_add(VARHDRSZ) as Size) as *mut text;
    dst = VARDATA(result).offset(len as isize);
    SET_VARSIZE(result, len.wrapping_add(VARHDRSZ) as Size);

    if pg_database_encoding_max_length() > 1 {
        /* multibyte version */
        while p < endp {
            let sz: c_int;

            sz = pg_mblen_range(p, endp);
            dst = dst.offset(-(sz as isize));
            memcpy(dst as *mut c_void, p as *const c_void, sz as usize);
            p = p.offset(sz as isize);
        }
    } else {
        /* single byte version */
        while p < endp {
            dst = dst.offset(-1);
            *dst = *p;
            p = p.offset(1);
        }
    }

    PointerGetDatum(result)
}

/*
 * Support macros for text_format()
 */
const TEXT_FORMAT_FLAG_MINUS: c_int = 0x0001; /* is minus flag present? */

/*
 * #define ADVANCE_PARSE_POINTER(ptr,end_ptr) \
 *	do { \
 *		if (++(ptr) >= (end_ptr)) \
 *			ereport(ERROR, \
 *					(errcode(ERRCODE_INVALID_PARAMETER_VALUE), \
 *					 errmsg("unterminated format() type specifier"), \
 *					 errhint("For a single \"%%\" use \"%%%%\"."))); \
 *	} while (0)
 *
 * A macro, so that the error reports the function that expands it.
 */
macro_rules! ADVANCE_PARSE_POINTER {
    ($ptr:expr, $end_ptr:expr) => {{
        $ptr = $ptr.offset(1);
        if $ptr >= $end_ptr {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("unterminated format() type specifier"),
                errhint!("For a single \"%%\" use \"%%%%\".")
            );
        }
    }};
}

/*
 * Returns a formatted string
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_format(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(text_format);
    let fmt: *mut text;
    let mut str = MaybeUninit::<StringInfoData>::uninit();
    let mut cp: *const c_char;
    let start_ptr: *const c_char;
    let end_ptr: *const c_char;
    let result: *mut text;
    let mut arg: c_int;
    let funcvariadic: bool;
    let nargs: c_int;
    let mut elements: *mut Datum = null_mut();
    let mut nulls: *mut bool = null_mut();
    let mut element_type: Oid = InvalidOid;
    let mut prev_type: Oid = InvalidOid;
    let mut prev_width_type: Oid = InvalidOid;
    let mut typoutputfinfo = MaybeUninit::<FmgrInfo>::uninit();
    let mut typoutputinfo_width = MaybeUninit::<FmgrInfo>::uninit();

    /* When format string is null, immediately return null */
    if PG_ARGISNULL(fcinfo, 0) {
        PG_RETURN_NULL!(fcinfo);
    }

    /* If argument is marked VARIADIC, expand array into elements */
    if get_fn_expr_variadic((*fcinfo).flinfo) {
        let arr: *mut ArrayType;
        /* filled in by get_typlenbyvalalign(); zero for Rust */
        let mut elmlen: int16 = 0;
        let mut elmbyval: bool = false;
        let mut elmalign: c_char = 0;
        /* filled in by deconstruct_array() in one branch; zero for Rust */
        let mut nitems: c_int = 0;

        /* Should have just the one argument */
        Assert!(PG_NARGS(fcinfo) == 2);

        /* If argument is NULL, we treat it as zero-length array */
        if PG_ARGISNULL(fcinfo, 1) {
            nitems = 0;
        } else {
            /*
             * Non-null argument had better be an array.  We assume that any
             * call context that could let get_fn_expr_variadic return true
             * will have checked that a VARIADIC-labeled parameter actually is
             * an array.  So it should be okay to just Assert that it's an
             * array rather than doing a full-fledged error check.
             */
            Assert!(OidIsValid(get_base_element_type(get_fn_expr_argtype(
                (*fcinfo).flinfo,
                1
            ))));

            /* OK, safe to fetch the array value */
            arr = PG_GETARG_ARRAYTYPE_P(fcinfo, 1);

            /* Get info about array element type */
            element_type = ARR_ELEMTYPE(arr);
            get_typlenbyvalalign(
                element_type,
                &raw mut elmlen,
                &raw mut elmbyval,
                &raw mut elmalign,
            );

            /* Extract all array elements */
            deconstruct_array(
                arr,
                element_type,
                elmlen as c_int,
                elmbyval,
                elmalign,
                &raw mut elements,
                &raw mut nulls,
                &raw mut nitems,
            );
        }

        nargs = nitems.wrapping_add(1);
        funcvariadic = true;
    } else {
        /* Non-variadic case, we'll process the arguments individually */
        nargs = PG_NARGS(fcinfo) as c_int;
        funcvariadic = false;
    }

    /* Setup for main loop. */
    fmt = PG_GETARG_TEXT_PP(fcinfo, 0);
    start_ptr = VARDATA_ANY(fmt);
    end_ptr = start_ptr.add(VARSIZE_ANY_EXHDR(fmt));
    initStringInfo(str.as_mut_ptr());
    arg = 1; /* next argument position to print */

    /* Scan format string, looking for conversion specifiers. */
    cp = start_ptr;
    while cp < end_ptr {
        /* set by text_format_parse_format(); zero for Rust */
        let mut argpos: c_int = 0;
        let mut widthpos: c_int = 0;
        let mut flags: c_int = 0;
        let mut width: c_int = 0;
        let mut value: Datum;
        let mut isNull: bool;
        let mut typid: Oid;

        /*
         * If it's not the start of a conversion specifier, just copy it to
         * the output buffer.
         */
        if *cp != b'%' as c_char {
            appendStringInfoCharMacro(str.as_mut_ptr(), *cp);
            cp = cp.offset(1);
            continue;
        }

        ADVANCE_PARSE_POINTER!(cp, end_ptr);

        /* Easy case: %% outputs a single % */
        if *cp == b'%' as c_char {
            appendStringInfoCharMacro(str.as_mut_ptr(), *cp);
            cp = cp.offset(1);
            continue;
        }

        /* Parse the optional portions of the format specifier */
        cp = text_format_parse_format(
            cp,
            end_ptr,
            &raw mut argpos,
            &raw mut widthpos,
            &raw mut flags,
            &raw mut width,
        );

        /*
         * Next we should see the main conversion specifier.  Whether or not
         * an argument position was present, it's known that at least one
         * character remains in the string at this point.  Experience suggests
         * that it's worth checking that that character is one of the expected
         * ones before we try to fetch arguments, so as to produce the least
         * confusing response to a mis-formatted specifier.
         */
        if strchr(c"sIL".as_ptr(), *cp as c_int).is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "unrecognized format() type specifier \"%.*s\"",
                    pg_mblen_range(cp, end_ptr),
                    cp
                ),
                errhint!("For a single \"%%\" use \"%%%%\".")
            );
        }

        /* If indirect width was specified, get its value */
        if widthpos >= 0 {
            /* Collect the specified or next argument position */
            if widthpos > 0 {
                arg = widthpos;
            }
            if arg >= nargs {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("too few arguments for format()")
                );
            }

            /* Get the value and type of the selected argument */
            if !funcvariadic {
                value = PG_GETARG_DATUM(fcinfo, arg as usize);
                isNull = PG_ARGISNULL(fcinfo, arg as usize);
                typid = get_fn_expr_argtype((*fcinfo).flinfo, arg);
            } else {
                value = *elements.offset((arg - 1) as isize);
                isNull = *nulls.offset((arg - 1) as isize);
                typid = element_type;
            }
            if !OidIsValid(typid) {
                elog!(ERROR, "could not determine data type of format() input");
            }

            arg += 1;

            /* We can treat NULL width the same as zero */
            if isNull {
                width = 0;
            } else if typid == INT4OID as Oid {
                width = DatumGetInt32(value);
            } else if typid == INT2OID as Oid {
                width = DatumGetInt16(value) as c_int;
            } else {
                /* For less-usual datatypes, convert to text then to int */
                let str: *mut c_char;

                if typid != prev_width_type {
                    /* filled in by getTypeOutputInfo(); zero for Rust */
                    let mut typoutputfunc: Oid = 0;
                    let mut typIsVarlena: bool = false;

                    getTypeOutputInfo(typid, &raw mut typoutputfunc, &raw mut typIsVarlena);
                    fmgr_info(typoutputfunc, typoutputinfo_width.as_mut_ptr());
                    prev_width_type = typid;
                }

                str = OutputFunctionCall(typoutputinfo_width.as_mut_ptr(), value);

                /* pg_strtoint32 will complain about bad data or overflow */
                width = pg_strtoint32(str);

                pfree(str as *mut c_void);
            }
        }

        /* Collect the specified or next argument position */
        if argpos > 0 {
            arg = argpos;
        }
        if arg >= nargs {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("too few arguments for format()")
            );
        }

        /* Get the value and type of the selected argument */
        if !funcvariadic {
            value = PG_GETARG_DATUM(fcinfo, arg as usize);
            isNull = PG_ARGISNULL(fcinfo, arg as usize);
            typid = get_fn_expr_argtype((*fcinfo).flinfo, arg);
        } else {
            value = *elements.offset((arg - 1) as isize);
            isNull = *nulls.offset((arg - 1) as isize);
            typid = element_type;
        }
        if !OidIsValid(typid) {
            elog!(ERROR, "could not determine data type of format() input");
        }

        arg += 1;

        /*
         * Get the appropriate typOutput function, reusing previous one if
         * same type as previous argument.  That's particularly useful in the
         * variadic-array case, but often saves work even for ordinary calls.
         */
        if typid != prev_type {
            /* filled in by getTypeOutputInfo(); zero for Rust */
            let mut typoutputfunc: Oid = 0;
            let mut typIsVarlena: bool = false;

            getTypeOutputInfo(typid, &raw mut typoutputfunc, &raw mut typIsVarlena);
            fmgr_info(typoutputfunc, typoutputfinfo.as_mut_ptr());
            prev_type = typid;
        }

        /*
         * And now we can format the value.
         */
        match *cp as u8 {
            b's' | b'I' | b'L' => {
                text_format_string_conversion(
                    str.as_mut_ptr(),
                    *cp,
                    typoutputfinfo.as_mut_ptr(),
                    value,
                    isNull,
                    flags,
                    width,
                );
            }
            _ => {
                /* should not get here, because of previous check */
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "unrecognized format() type specifier \"%.*s\"",
                        pg_mblen_range(cp, end_ptr),
                        cp
                    ),
                    errhint!("For a single \"%%\" use \"%%%%\".")
                );
            }
        }
        cp = cp.offset(1);
    }

    /* Don't need deconstruct_array results anymore. */
    if !elements.is_null() {
        pfree(elements as *mut c_void);
    }
    if !nulls.is_null() {
        pfree(nulls as *mut c_void);
    }

    /* Generate results. */
    result = cstring_to_text_with_len((*str.as_ptr()).data, (*str.as_ptr()).len);
    pfree((*str.as_ptr()).data as *mut c_void);

    PointerGetDatum(result)
}

/*
 * Parse contiguous digits as a decimal number.
 *
 * Returns true if some digits could be parsed.
 * The value is returned into *value, and *ptr is advanced to the next
 * character to be parsed.
 *
 * Note parsing invariant: at least one character is known available before
 * string end (end_ptr) at entry, and this is still true at exit.
 */
unsafe fn text_format_parse_digits(
    ptr: *mut *const c_char,
    end_ptr: *const c_char,
    value: *mut c_int,
) -> bool {
    pg_func!(text_format_parse_digits);
    let mut found: bool = false;
    let mut cp: *const c_char = *ptr;
    let mut val: c_int = 0;

    while *cp >= b'0' as c_char && *cp <= b'9' as c_char {
        /* char - char is computed in int, then converted to int8 */
        let digit: int8 = (*cp as c_int - b'0' as c_int) as int8;

        if unlikely(pg_mul_s32_overflow(val, 10, &raw mut val))
            || unlikely(pg_add_s32_overflow(val, digit as int32, &raw mut val))
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                errmsg!("number is out of range")
            );
        }
        ADVANCE_PARSE_POINTER!(cp, end_ptr);
        found = true;
    }

    *ptr = cp;
    *value = val;

    found
}

/*
 * Parse a format specifier (generally following the SUS printf spec).
 *
 * We have already advanced over the initial '%', and we are looking for
 * [argpos][flags][width]type (but the type character is not consumed here).
 *
 * Inputs are start_ptr (the position after '%') and end_ptr (string end + 1).
 * Output parameters:
 *	argpos: argument position for value to be printed.  -1 means unspecified.
 *	widthpos: argument position for width.  Zero means the argument position
 *			was unspecified (ie, take the next arg) and -1 means no width
 *			argument (width was omitted or specified as a constant).
 *	flags: bitmask of flags.
 *	width: directly-specified width value.  Zero means the width was omitted
 *			(note it's not necessary to distinguish this case from an explicit
 *			zero width value).
 *
 * The function result is the next character position to be parsed, ie, the
 * location where the type character is/should be.
 *
 * Note parsing invariant: at least one character is known available before
 * string end (end_ptr) at entry, and this is still true at exit.
 */
unsafe fn text_format_parse_format(
    start_ptr: *const c_char,
    end_ptr: *const c_char,
    argpos: *mut c_int,
    widthpos: *mut c_int,
    flags: *mut c_int,
    width: *mut c_int,
) -> *const c_char {
    pg_func!(text_format_parse_format);
    let mut cp: *const c_char = start_ptr;
    /* set by text_format_parse_digits(); zero for Rust */
    let mut n: c_int = 0;

    /* set defaults for output parameters */
    *argpos = -1;
    *widthpos = -1;
    *flags = 0;
    *width = 0;

    /* try to identify first number */
    if text_format_parse_digits(&raw mut cp, end_ptr, &raw mut n) {
        if *cp != b'$' as c_char {
            /* Must be just a width and a type, so we're done */
            *width = n;
            return cp;
        }
        /* The number was argument position */
        *argpos = n;
        /* Explicit 0 for argument index is immediately refused */
        if n == 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("format specifies argument 0, but arguments are numbered from 1")
            );
        }
        ADVANCE_PARSE_POINTER!(cp, end_ptr);
    }

    /* Handle flags (only minus is supported now) */
    while *cp == b'-' as c_char {
        *flags |= TEXT_FORMAT_FLAG_MINUS;
        ADVANCE_PARSE_POINTER!(cp, end_ptr);
    }

    if *cp == b'*' as c_char {
        /* Handle indirect width */
        ADVANCE_PARSE_POINTER!(cp, end_ptr);
        if text_format_parse_digits(&raw mut cp, end_ptr, &raw mut n) {
            /* number in this position must be closed by $ */
            if *cp != b'$' as c_char {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("width argument position must be ended by \"$\"")
                );
            }
            /* The number was width argument position */
            *widthpos = n;
            /* Explicit 0 for argument index is immediately refused */
            if n == 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("format specifies argument 0, but arguments are numbered from 1")
                );
            }
            ADVANCE_PARSE_POINTER!(cp, end_ptr);
        } else {
            *widthpos = 0; /* width's argument position is unspecified */
        }
    } else {
        /* Check for direct width specification */
        if text_format_parse_digits(&raw mut cp, end_ptr, &raw mut n) {
            *width = n;
        }
    }

    /* cp should now be pointing at type character */
    cp
}

/*
 * Format a %s, %I, or %L conversion
 */
unsafe fn text_format_string_conversion(
    buf: StringInfo,
    conversion: c_char,
    typOutputInfo: *mut FmgrInfo,
    value: Datum,
    isNull: bool,
    flags: c_int,
    width: c_int,
) {
    pg_func!(text_format_string_conversion);
    let str: *mut c_char;

    /* Handle NULL arguments before trying to stringify the value. */
    if isNull {
        if conversion == b's' as c_char {
            text_format_append_string(buf, c"".as_ptr(), flags, width);
        } else if conversion == b'L' as c_char {
            text_format_append_string(buf, c"NULL".as_ptr(), flags, width);
        } else if conversion == b'I' as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                errmsg!("null values cannot be formatted as an SQL identifier")
            );
        }
        return;
    }

    /* Stringify. */
    str = OutputFunctionCall(typOutputInfo, value);

    /* Escape. */
    if conversion == b'I' as c_char {
        /* quote_identifier may or may not allocate a new string. */
        text_format_append_string(buf, quote_identifier(str), flags, width);
    } else if conversion == b'L' as c_char {
        let qstr: *mut c_char = quote_literal_cstr(str);

        text_format_append_string(buf, qstr, flags, width);
        /* quote_literal_cstr() always allocates a new string */
        pfree(qstr as *mut c_void);
    } else {
        text_format_append_string(buf, str, flags, width);
    }

    /* Cleanup. */
    pfree(str as *mut c_void);
}

/*
 * Append str to buf, padding as directed by flags/width
 */
unsafe fn text_format_append_string(
    buf: StringInfo,
    str: *const c_char,
    flags: c_int,
    mut width: c_int,
) {
    pg_func!(text_format_append_string);
    let mut align_to_left: bool = false;
    let len: c_int;

    /* fast path for typical easy case */
    if width == 0 {
        appendStringInfoString(buf, str);
        return;
    }

    if width < 0 {
        /* Negative width: implicit '-' flag, then take absolute value */
        align_to_left = true;
        /* -INT_MIN is undefined */
        #[allow(clippy::absurd_extreme_comparisons)] /* the C's test, kept as written */
        if width <= INT_MIN {
            ereport!(
                ERROR,
                errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                errmsg!("number is out of range")
            );
        }
        width = -width;
    } else if (flags & TEXT_FORMAT_FLAG_MINUS) != 0 {
        align_to_left = true;
    }

    len = pg_mbstrlen(str);
    if align_to_left {
        /* left justify */
        appendStringInfoString(buf, str);
        if len < width {
            appendStringInfoSpaces(buf, width - len);
        }
    } else {
        /* right justify */
        if len < width {
            appendStringInfoSpaces(buf, width - len);
        }
        appendStringInfoString(buf, str);
    }
}

/*
 * text_format_nv - nonvariadic wrapper for text_format function.
 *
 * note: this wrapper is necessary to pass the sanity check in opr_sanity,
 * which checks that all built-in functions that share the implementing C
 * function take the same number of arguments.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_format_nv(fcinfo: FunctionCallInfo) -> Datum {
    text_format(fcinfo)
}

/*
 * Helper function for Levenshtein distance functions. Faster than memcmp(),
 * for this use case.
 *
 * (static inline; levenshtein.rs, which varlena.c includes below, uses it)
 */
#[inline(always)]
pub(crate) unsafe fn rest_of_char_same(
    s1: *const c_char,
    s2: *const c_char,
    mut len: c_int,
) -> bool {
    while len > 0 {
        len -= 1;
        if *s1.offset(len as isize) != *s2.offset(len as isize) {
            return false;
        }
    }
    true
}

/*
 * Helper function for checking return value of Levenshtein distance functions.
 * We calculate it as an int64, but the distance functions return an int32.
 *
 * (static inline; levenshtein.rs, which varlena.c includes below, uses it)
 */
#[inline(always)]
pub(crate) unsafe fn levenshtein_result(res: int64) -> c_int {
    pg_func!(levenshtein_result);
    if unlikely(res < PG_INT32_MIN as int64 || res > PG_INT32_MAX as int64) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("levenshtein distance out of range")
        );
    }
    res as c_int
}

/* Expand each Levenshtein distance variant */
/*
 * #include "levenshtein.c"
 * #define LEVENSHTEIN_LESS_EQUAL
 * #include "levenshtein.c"
 *
 * The two expansions, varstr_levenshtein() and
 * varstr_levenshtein_less_equal(), are exported from levenshtein.rs, which
 * uses the two helpers above.  MAX_LEVENSHTEIN_STRLEN, which levenshtein.c
 * defines and the code below uses, comes from there too.
 */

/*
 * The following *ClosestMatch() functions can be used to determine whether a
 * user-provided string resembles any known valid values, which is useful for
 * providing hints in log messages, among other things.  Use these functions
 * like so:
 *
 *		initClosestMatch(&state, source_string, max_distance);
 *
 *		for (int i = 0; i < num_valid_strings; i++)
 *			updateClosestMatch(&state, valid_strings[i]);
 *
 *		closestMatch = getClosestMatch(&state);
 */

/*
 * Initialize the given state with the source string and maximum Levenshtein
 * distance to consider.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn initClosestMatch(
    state: *mut ClosestMatchState,
    source: *const c_char,
    max_d: c_int,
) {
    Assert!(!state.is_null());
    Assert!(max_d >= 0);

    (*state).source = source;
    (*state).min_d = -1;
    (*state).max_d = max_d;
    (*state).match_ = core::ptr::null();
}

/*
 * If the candidate string is a closer match than the current one saved (or
 * there is no match saved), save it as the closest match.
 *
 * If the source or candidate string is NULL, empty, or too long, this function
 * takes no action.  Likewise, if the Levenshtein distance exceeds the maximum
 * allowed or more than half the characters are different, no action is taken.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn updateClosestMatch(
    state: *mut ClosestMatchState,
    candidate: *const c_char,
) {
    let dist: c_int;

    Assert!(!state.is_null());

    if (*state).source.is_null()
        || *(*state).source.offset(0) == b'\0' as c_char
        || candidate.is_null()
        || *candidate.offset(0) == b'\0' as c_char
    {
        return;
    }

    /*
     * To avoid ERROR-ing, we check the lengths here instead of setting
     * 'trusted' to false in the call to varstr_levenshtein_less_equal().
     */
    /* size_t > int: compared in size_t */
    if strlen((*state).source) > MAX_LEVENSHTEIN_STRLEN as usize
        || strlen(candidate) > MAX_LEVENSHTEIN_STRLEN as usize
    {
        return;
    }

    dist = varstr_levenshtein_less_equal(
        (*state).source,
        strlen((*state).source) as c_int,
        candidate,
        strlen(candidate) as c_int,
        1,
        1,
        1,
        (*state).max_d,
        true,
    );
    /* int <= size_t: dist is converted to size_t */
    if dist <= (*state).max_d
        && dist as usize <= strlen((*state).source) / 2
        && ((*state).min_d == -1 || dist < (*state).min_d)
    {
        (*state).min_d = dist;
        (*state).match_ = candidate;
    }
}

/*
 * Return the closest match.  If no suitable candidates were provided via
 * updateClosestMatch(), return NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getClosestMatch(state: *mut ClosestMatchState) -> *const c_char {
    Assert!(!state.is_null());

    (*state).match_
}

/*
 * Unicode support
 */

#[allow(unused_assignments)] /* form's initializer is the C's, though never read */
unsafe fn unicode_norm_form_from_string(formstr: *const c_char) -> UnicodeNormalizationForm {
    pg_func!(unicode_norm_form_from_string);
    /* -1 converted to the enum's type, as the C's initializer is */
    let mut form: UnicodeNormalizationForm = -1i32 as UnicodeNormalizationForm;

    /*
     * Might as well check this while we're here.
     */
    if GetDatabaseEncoding() != PG_UTF8 as c_int {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("Unicode normalization can only be performed if server encoding is UTF8")
        );
    }

    if pg_strcasecmp(formstr, c"NFC".as_ptr()) == 0 {
        form = UNICODE_NFC;
    } else if pg_strcasecmp(formstr, c"NFD".as_ptr()) == 0 {
        form = UNICODE_NFD;
    } else if pg_strcasecmp(formstr, c"NFKC".as_ptr()) == 0 {
        form = UNICODE_NFKC;
    } else if pg_strcasecmp(formstr, c"NFKD".as_ptr()) == 0 {
        form = UNICODE_NFKD;
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid normalization form: %s", formstr)
        );
    }

    form
}

/*
 * Returns version of Unicode used by Postgres in "major.minor" format (the
 * same format as the Unicode version reported by ICU). The third component
 * ("update version") never involves additions to the character repertoire and
 * is unimportant for most purposes.
 *
 * See: https://unicode.org/versions/
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn unicode_version(_fcinfo: FunctionCallInfo) -> Datum {
    PointerGetDatum(cstring_to_text(PG_UNICODE_VERSION.as_ptr()))
}

/*
 * Returns version of Unicode used by ICU, if enabled; otherwise NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn icu_unicode_version(fcinfo: FunctionCallInfo) -> Datum {
    let version: *const c_char = pg_icu_unicode_version();

    if !version.is_null() {
        PointerGetDatum(cstring_to_text(version))
    } else {
        PG_RETURN_NULL!(fcinfo);
    }
}

/*
 * Check whether the string contains only assigned Unicode code
 * points. Requires that the database encoding is UTF-8.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn unicode_assigned(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(unicode_assigned);
    let input: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let mut p: *mut c_uchar;
    let size: c_int;

    if GetDatabaseEncoding() != PG_UTF8 as c_int {
        ereport!(
            ERROR,
            errmsg!("Unicode categorization can only be performed if server encoding is UTF8")
        );
    }

    /* convert to char32_t */
    size = pg_mbstrlen_with_len(VARDATA_ANY(input), VARSIZE_ANY_EXHDR(input) as c_int);
    p = VARDATA_ANY(input) as *mut c_uchar;
    let mut i: c_int = 0;
    while i < size {
        let uchar: char32_t = utf8_to_unicode(p);
        let category: c_int = unicode_category(uchar) as c_int;

        if category == PG_U_UNASSIGNED as c_int {
            return BoolGetDatum(false);
        }

        p = p.offset(pg_utf_mblen(p) as isize);
        i += 1;
    }

    BoolGetDatum(true)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn unicode_normalize_func(fcinfo: FunctionCallInfo) -> Datum {
    let input: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let formstr: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 1));
    let form: UnicodeNormalizationForm;
    let mut size: usize;
    let input_chars: *mut char32_t;
    let output_chars: *mut char32_t;
    let mut p: *mut c_uchar;
    let result: *mut text;
    let mut i: usize;

    form = unicode_norm_form_from_string(formstr);

    /* convert to char32_t */
    /* the int result is converted to size_t, sign-extended */
    size = pg_mbstrlen_with_len(VARDATA_ANY(input), VARSIZE_ANY_EXHDR(input) as c_int) as usize;
    input_chars = palloc_array::<char32_t>(size.wrapping_add(1));
    p = VARDATA_ANY(input) as *mut c_uchar;
    i = 0;
    while i < size {
        *input_chars.add(i) = utf8_to_unicode(p);
        p = p.offset(pg_utf_mblen(p) as isize);
        i += 1;
    }
    *input_chars.add(i) = b'\0' as char32_t;
    Assert!(p as *mut c_char == VARDATA_ANY(input).add(VARSIZE_ANY_EXHDR(input)));

    /* action */
    output_chars = unicode_normalize(form, input_chars);

    /* convert back to UTF-8 string */
    size = 0;
    let mut wp: *mut char32_t = output_chars;
    while *wp != 0 {
        /* uninitialized in the C; zero for Rust */
        let mut buf: [c_uchar; 4] = [0; 4];

        unicode_to_utf8(*wp, buf.as_mut_ptr());
        size = size.wrapping_add(pg_utf_mblen(buf.as_ptr()) as usize);
        wp = wp.add(1);
    }

    /* size_t + int is computed in size_t */
    result = palloc(size.wrapping_add(VARHDRSZ as usize)) as *mut text;
    SET_VARSIZE(result, size.wrapping_add(VARHDRSZ as usize));

    p = VARDATA_ANY(result) as *mut c_uchar;
    let mut wp: *mut char32_t = output_chars;
    while *wp != 0 {
        unicode_to_utf8(*wp, p);
        p = p.offset(pg_utf_mblen(p) as isize);
        wp = wp.add(1);
    }
    Assert!(p as *mut c_char == (result as *mut c_char).add(size + VARHDRSZ as usize));

    PointerGetDatum(result)
}

/*
 * Check whether the string is in the specified Unicode normalization form.
 *
 * This is done by converting the string to the specified normal form and then
 * comparing that to the original string.  To speed that up, we also apply the
 * "quick check" algorithm specified in UAX #15, which can give a yes or no
 * answer for many strings by just scanning the string once.
 *
 * This function should generally be optimized for the case where the string
 * is in fact normalized.  In that case, we'll end up looking at the entire
 * string, so it's probably not worth doing any incremental conversion etc.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn unicode_is_normalized(fcinfo: FunctionCallInfo) -> Datum {
    let input: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let formstr: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 1));
    let form: UnicodeNormalizationForm;
    let size: usize;
    let input_chars: *mut char32_t;
    let output_chars: *mut char32_t;
    let mut p: *mut c_uchar;
    let mut i: usize;
    let quickcheck: UnicodeNormalizationQC;
    let mut output_size: usize;
    let result: bool;

    form = unicode_norm_form_from_string(formstr);

    /* convert to char32_t */
    /* the int result is converted to size_t, sign-extended */
    size = pg_mbstrlen_with_len(VARDATA_ANY(input), VARSIZE_ANY_EXHDR(input) as c_int) as usize;
    input_chars = palloc_array::<char32_t>(size.wrapping_add(1));
    p = VARDATA_ANY(input) as *mut c_uchar;
    i = 0;
    while i < size {
        *input_chars.add(i) = utf8_to_unicode(p);
        p = p.offset(pg_utf_mblen(p) as isize);
        i += 1;
    }
    *input_chars.add(i) = b'\0' as char32_t;
    Assert!(p as *mut c_char == VARDATA_ANY(input).add(VARSIZE_ANY_EXHDR(input)));

    /* quick check (see UAX #15) */
    quickcheck = unicode_is_normalized_quickcheck(form, input_chars);
    if quickcheck == UNICODE_NORM_QC_YES {
        return BoolGetDatum(true);
    } else if quickcheck == UNICODE_NORM_QC_NO {
        return BoolGetDatum(false);
    }

    /* normalize and compare with original */
    output_chars = unicode_normalize(form, input_chars);

    output_size = 0;
    let mut wp: *mut char32_t = output_chars;
    while *wp != 0 {
        output_size += 1;
        wp = wp.add(1);
    }

    result = (size == output_size)
        && (memcmp(
            input_chars as *const c_void,
            output_chars as *const c_void,
            size.wrapping_mul(size_of::<char32_t>()),
        ) == 0);

    BoolGetDatum(result)
}

/*
 * Check if first n chars are hexadecimal digits
 */
unsafe fn isxdigits_n(instr: *const c_char, n: usize) -> bool {
    let mut i: usize = 0;
    while i < n {
        if isxdigit(*instr.add(i) as c_uchar as c_int) == 0 {
            return false;
        }
        i += 1;
    }

    true
}

unsafe fn hexval(c: c_uchar) -> c_uint {
    pg_func!(hexval);
    /* each difference is computed in int and converted to unsigned int */
    if c >= b'0' && c <= b'9' {
        return (c as c_int - b'0' as c_int) as c_uint;
    }
    if c >= b'a' && c <= b'f' {
        return (c as c_int - b'a' as c_int + 0xA) as c_uint;
    }
    if c >= b'A' && c <= b'F' {
        return (c as c_int - b'A' as c_int + 0xA) as c_uint;
    }
    elog!(ERROR, "invalid hexadecimal digit");
    /* return 0;  not reached */
}

/*
 * Translate string with hexadecimal digits to number
 */
unsafe fn hexval_n(instr: *const c_char, n: usize) -> c_uint {
    let mut result: c_uint = 0;

    let mut i: usize = 0;
    while i < n {
        /* n <= 8, so the shift is at most 28 */
        result = result.wrapping_add(hexval(*instr.add(i) as c_uchar) << (4 * (n - i - 1)));
        i += 1;
    }

    result
}

/*
 * Replaces Unicode escape sequences by Unicode characters
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn unistr(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(unistr);
    let input_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let mut instr: *mut c_char;
    let mut len: c_int;
    let mut str = MaybeUninit::<StringInfoData>::uninit();
    let result: *mut text;
    let mut pair_first: char16_t = 0;
    /* uninitialized in the C; zero for Rust */
    let mut cbuf: [c_char; (MAX_UNICODE_EQUIVALENT_STRING + 1) as usize] =
        [0; (MAX_UNICODE_EQUIVALENT_STRING + 1) as usize];

    instr = VARDATA_ANY(input_text);
    len = VARSIZE_ANY_EXHDR(input_text) as c_int;

    initStringInfo(str.as_mut_ptr());

    /* every "goto invalid_pair" is a break out of this block */
    'invalid_pair: {
        while len > 0 {
            if *instr.offset(0) == b'\\' as c_char {
                if len >= 2 && *instr.offset(1) == b'\\' as c_char {
                    if pair_first != 0 {
                        break 'invalid_pair;
                    }
                    appendStringInfoChar(str.as_mut_ptr(), b'\\' as c_char);
                    instr = instr.offset(2);
                    len -= 2;
                } else if (len >= 5 && isxdigits_n(instr.offset(1), 4))
                    || (len >= 6
                        && *instr.offset(1) == b'u' as c_char
                        && isxdigits_n(instr.offset(2), 4))
                {
                    let mut unicode: char32_t;
                    let offset: c_int = if *instr.offset(1) == b'u' as c_char {
                        2
                    } else {
                        1
                    };

                    unicode = hexval_n(instr.offset(offset as isize), 4);

                    if !is_valid_unicode_codepoint(unicode) {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                            errmsg!("invalid Unicode code point: %04X", unicode)
                        );
                    }

                    if pair_first != 0 {
                        if is_utf16_surrogate_second(unicode) {
                            unicode = surrogate_pair_to_codepoint(pair_first, unicode as char16_t);
                            pair_first = 0;
                        } else {
                            break 'invalid_pair;
                        }
                    } else if is_utf16_surrogate_second(unicode) {
                        break 'invalid_pair;
                    }

                    if is_utf16_surrogate_first(unicode) {
                        pair_first = unicode as char16_t;
                    } else {
                        pg_unicode_to_server(unicode, cbuf.as_mut_ptr() as *mut c_uchar);
                        appendStringInfoString(str.as_mut_ptr(), cbuf.as_ptr());
                    }

                    instr = instr.offset((4 + offset) as isize);
                    len -= 4 + offset;
                } else if len >= 8
                    && *instr.offset(1) == b'+' as c_char
                    && isxdigits_n(instr.offset(2), 6)
                {
                    let mut unicode: char32_t;

                    unicode = hexval_n(instr.offset(2), 6);

                    if !is_valid_unicode_codepoint(unicode) {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                            errmsg!("invalid Unicode code point: %04X", unicode)
                        );
                    }

                    if pair_first != 0 {
                        if is_utf16_surrogate_second(unicode) {
                            unicode = surrogate_pair_to_codepoint(pair_first, unicode as char16_t);
                            pair_first = 0;
                        } else {
                            break 'invalid_pair;
                        }
                    } else if is_utf16_surrogate_second(unicode) {
                        break 'invalid_pair;
                    }

                    if is_utf16_surrogate_first(unicode) {
                        pair_first = unicode as char16_t;
                    } else {
                        pg_unicode_to_server(unicode, cbuf.as_mut_ptr() as *mut c_uchar);
                        appendStringInfoString(str.as_mut_ptr(), cbuf.as_ptr());
                    }

                    instr = instr.offset(8);
                    len -= 8;
                } else if len >= 10
                    && *instr.offset(1) == b'U' as c_char
                    && isxdigits_n(instr.offset(2), 8)
                {
                    let mut unicode: char32_t;

                    unicode = hexval_n(instr.offset(2), 8);

                    if !is_valid_unicode_codepoint(unicode) {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                            errmsg!("invalid Unicode code point: %04X", unicode)
                        );
                    }

                    if pair_first != 0 {
                        if is_utf16_surrogate_second(unicode) {
                            unicode = surrogate_pair_to_codepoint(pair_first, unicode as char16_t);
                            pair_first = 0;
                        } else {
                            break 'invalid_pair;
                        }
                    } else if is_utf16_surrogate_second(unicode) {
                        break 'invalid_pair;
                    }

                    if is_utf16_surrogate_first(unicode) {
                        pair_first = unicode as char16_t;
                    } else {
                        pg_unicode_to_server(unicode, cbuf.as_mut_ptr() as *mut c_uchar);
                        appendStringInfoString(str.as_mut_ptr(), cbuf.as_ptr());
                    }

                    instr = instr.offset(10);
                    len -= 10;
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!("invalid Unicode escape"),
                        errhint!(
                            "Unicode escapes must be \\XXXX, \\+XXXXXX, \\uXXXX, or \\UXXXXXXXX."
                        )
                    );
                }
            } else {
                if pair_first != 0 {
                    break 'invalid_pair;
                }

                appendStringInfoChar(str.as_mut_ptr(), *instr);
                instr = instr.offset(1);
                len -= 1;
            }
        }

        /* unfinished surrogate pair? */
        if pair_first != 0 {
            break 'invalid_pair;
        }

        result = cstring_to_text_with_len((*str.as_ptr()).data, (*str.as_ptr()).len);
        pfree((*str.as_ptr()).data as *mut c_void);

        return PointerGetDatum(result);
    }

    /* invalid_pair: */
    ereport!(
        ERROR,
        errcode(ERRCODE_SYNTAX_ERROR),
        errmsg!("invalid Unicode surrogate pair")
    );
    /* PG_RETURN_NULL();  keep compiler quiet: not reached */
}
