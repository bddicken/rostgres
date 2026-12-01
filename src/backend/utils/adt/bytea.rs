/*-------------------------------------------------------------------------
 *
 * bytea.rs
 *	  Functions for the bytea type.
 *
 * Portions Copyright (c) 2025-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/bytea.rs
 *
 * Ported from bytea.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::{memcmp, memcpy, memset, strlen};
use pg_sys::*;

pg_check_decl!(byteain(_));
pg_check_decl!(byteaout(_));
pg_check_decl!(bytearecv(_));
pg_check_decl!(byteasend(_));
pg_check_decl!(bytea_string_agg_transfn(_));
pg_check_decl!(bytea_string_agg_finalfn(_));
pg_check_decl!(byteaoctetlen(_));
pg_check_decl!(byteacat(_));
pg_check_decl!(byteaoverlay(_));
pg_check_decl!(byteaoverlay_no_len(_));
pg_check_decl!(bytea_substr(_));
pg_check_decl!(bytea_substr_no_len(_));
pg_check_decl!(bytea_bit_count(_));
pg_check_decl!(byteapos(_));
pg_check_decl!(byteaGetByte(_));
pg_check_decl!(byteaGetBit(_));
pg_check_decl!(byteaSetByte(_));
pg_check_decl!(byteaSetBit(_));
pg_check_decl!(bytea_reverse(_));
pg_check_decl!(byteaeq(_));
pg_check_decl!(byteane(_));
pg_check_decl!(bytealt(_));
pg_check_decl!(byteale(_));
pg_check_decl!(byteagt(_));
pg_check_decl!(byteage(_));
pg_check_decl!(byteacmp(_));
pg_check_decl!(bytea_larger(_));
pg_check_decl!(bytea_smaller(_));
pg_check_decl!(bytea_sortsupport(_));
pg_check_decl!(bytea_int2(_));
pg_check_decl!(bytea_int4(_));
pg_check_decl!(bytea_int8(_));
pg_check_decl!(int2_bytea(_));
pg_check_decl!(int4_bytea(_));
pg_check_decl!(int8_bytea(_));
pg_check_decl!(bytea_uuid(_));
pg_check_decl!(uuid_bytea(_));

/* GUC variable */
#[unsafe(no_mangle)]
pub static mut bytea_output: c_int = BYTEA_OUTPUT_HEX as c_int;

/* bytea_output has the type utils/bytea.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [&raw mut pg_sys::bytea_output, &raw mut bytea_output];
    }
};

#[repr(C)]
struct ByteaSortSupport {
    abbr_card: hyperLogLogState, /* Abbreviated key cardinality state */
    full_card: hyperLogLogState, /* Full key cardinality state */
    prop_card: f64,              /* Required cardinality proportion */
}

/*
 * bytea_catenate
 *	Guts of byteacat(), broken out so it can be used by other functions
 *
 * Arguments can be in short-header form, but not compressed or out-of-line
 */
unsafe fn bytea_catenate(t1: *mut bytea, t2: *mut bytea) -> *mut bytea {
    let result: *mut bytea;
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
    result = palloc(len as Size) as *mut bytea;

    /* Set size of result string... */
    SET_VARSIZE(result, len as Size);

    /* Fill data field of result string... */
    ptr = VARDATA(result);
    if len1 > 0 {
        memcpy(
            ptr as *mut c_void,
            VARDATA_ANY(t1) as *const c_void,
            len1 as usize,
        );
    }
    if len2 > 0 {
        memcpy(
            ptr.offset(len1 as isize) as *mut c_void,
            VARDATA_ANY(t2) as *const c_void,
            len2 as usize,
        );
    }

    result
}

/*
 * #define PG_STR_GET_BYTEA(str_) \
 *	DatumGetByteaPP(DirectFunctionCall1(byteain, CStringGetDatum(str_)))
 */
unsafe fn PG_STR_GET_BYTEA(str_: *const c_char) -> *mut bytea {
    DatumGetByteaPP(DirectFunctionCall1(byteain, CStringGetDatum(str_)))
}

unsafe fn bytea_substring(
    str: Datum,
    S: c_int,
    L: c_int,
    length_not_specified: bool,
) -> *mut bytea {
    pg_func!(bytea_substring);
    let S1: int32; /* adjusted start position */
    let L1: int32; /* adjusted substring length */
    let mut E: int32 = 0; /* end position */

    /*
     * The logic here should generally match text_substring().
     */
    S1 = Max(S, 1);

    if length_not_specified {
        /*
         * Not passed a length - DatumGetByteaPSlice() grabs everything to the
         * end of the string if we pass it a negative value for length.
         */
        L1 = -1;
    } else if L < 0 {
        /* SQL99 says to throw an error for E < S, i.e., negative length */
        ereport!(
            ERROR,
            errcode(ERRCODE_SUBSTRING_ERROR),
            errmsg!("negative substring length not allowed")
        );
        /* L1 = -1;  silence stupider compilers: unreachable after ERROR */
    } else if pg_add_s32_overflow(S, L, &raw mut E) {
        /*
         * L could be large enough for S + L to overflow, in which case the
         * substring must run to end of string.
         */
        L1 = -1;
    } else {
        /*
         * A zero or negative value for the end position can happen if the
         * start was negative or one. SQL99 says to return a zero-length
         * string.
         */
        if E < 1 {
            return PG_STR_GET_BYTEA(c"".as_ptr());
        }

        L1 = E.wrapping_sub(S1);
    }

    /*
     * If the start position is past the end of the string, SQL99 says to
     * return a zero-length string -- DatumGetByteaPSlice() will do that for
     * us.  We need only convert S1 to zero-based starting position.
     */
    DatumGetByteaPSlice(str, S1 - 1, L1)
}

unsafe fn bytea_overlay(t1: *mut bytea, t2: *mut bytea, sp: c_int, sl: c_int) -> *mut bytea {
    pg_func!(bytea_overlay);
    let mut result: *mut bytea;
    let s1: *mut bytea;
    let s2: *mut bytea;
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

    s1 = bytea_substring(PointerGetDatum(t1), 1, sp - 1, false);
    s2 = bytea_substring(PointerGetDatum(t1), sp_pl_sl, -1, true);
    result = bytea_catenate(s1, t2);
    result = bytea_catenate(result, s2);

    result
}

/*****************************************************************************
 *	 USER I/O ROUTINES														 *
 *****************************************************************************/

/* #define VAL(CH)			((CH) - '0') */
#[inline(always)]
fn VAL(CH: c_char) -> c_int {
    CH as c_int - b'0' as c_int
}

/* #define DIG(VAL)		((VAL) + '0') */
#[inline(always)]
fn DIG(VAL: c_int) -> c_int {
    VAL + b'0' as c_int
}

/*
 *		byteain			- converts from printable representation of byte array
 *
 *		Non-printable characters must be passed as '\nnn' (octal) and are
 *		converted to internal form.  '\' must be passed as '\\'.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn byteain(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(byteain);
    let inputText: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let len: usize = strlen(inputText);
    let mut bc: usize;
    let mut tp: *mut c_char;
    let mut rp: *mut c_char;
    let result: *mut bytea;

    /* Recognize hex input */
    if *inputText.add(0) == b'\\' as c_char && *inputText.add(1) == b'x' as c_char {
        bc = (len - 2) / 2 + VARHDRSZ as usize; /* maximum possible length */
        result = palloc(bc) as *mut bytea;
        bc = hex_decode_safe(inputText.add(2), len - 2, VARDATA(result), escontext) as usize;
        SET_VARSIZE(result, bc + VARHDRSZ as usize); /* actual length */

        return PointerGetDatum(result);
    }

    /* Else, it's the traditional escaped style */
    result = palloc(len + VARHDRSZ as usize) as *mut bytea; /* maximum possible length */

    tp = inputText;
    rp = VARDATA(result);
    while *tp != b'\0' as c_char {
        if *tp.add(0) != b'\\' as c_char {
            *rp = *tp;
            rp = rp.add(1);
            tp = tp.add(1);
        } else if (*tp.add(1) >= b'0' as c_char && *tp.add(1) <= b'3' as c_char)
            && (*tp.add(2) >= b'0' as c_char && *tp.add(2) <= b'7' as c_char)
            && (*tp.add(3) >= b'0' as c_char && *tp.add(3) <= b'7' as c_char)
        {
            let mut v: c_int;

            v = VAL(*tp.add(1));
            v <<= 3;
            v += VAL(*tp.add(2));
            v <<= 3;
            *rp = (v + VAL(*tp.add(3))) as c_char;
            rp = rp.add(1);

            tp = tp.add(4);
        } else if *tp.add(1) == b'\\' as c_char {
            *rp = b'\\' as c_char;
            rp = rp.add(1);
            tp = tp.add(2);
        } else {
            /*
             * one backslash, not followed by another or ### valid octal
             */
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("invalid input syntax for type %s", c"bytea")
            );
        }
    }

    bc = rp.offset_from(VARDATA(result)) as usize; /* actual length */
    SET_VARSIZE(result, bc + VARHDRSZ as usize);

    PointerGetDatum(result)
}

/*
 *		byteaout		- converts to printable representation of byte array
 *
 *		In the traditional escaped format, non-printable characters are
 *		printed as '\nnn' (octal) and '\' as '\\'.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn byteaout(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(byteaout);
    let vlena: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let result: *mut c_char;
    let mut rp: *mut c_char;

    if bytea_output == BYTEA_OUTPUT_HEX as c_int {
        /* Print hex format */
        result = palloc(
            VARSIZE_ANY_EXHDR(vlena)
                .wrapping_mul(2)
                .wrapping_add(2)
                .wrapping_add(1),
        ) as *mut c_char;
        rp = result;
        *rp = b'\\' as c_char;
        rp = rp.add(1);
        *rp = b'x' as c_char;
        rp = rp.add(1);
        rp = rp.add(hex_encode(VARDATA_ANY(vlena), VARSIZE_ANY_EXHDR(vlena), rp) as usize);
    } else if bytea_output == BYTEA_OUTPUT_ESCAPE as c_int {
        /* Print traditional escaped format */
        let mut vp: *mut c_char;
        let mut len: uint64;
        let mut i: c_int;

        len = 1; /* empty string has 1 char */
        vp = VARDATA_ANY(vlena);
        i = VARSIZE_ANY_EXHDR(vlena) as c_int;
        while i != 0 {
            if *vp == b'\\' as c_char {
                len += 2;
            } else if (*vp as c_uchar) < 0x20 || (*vp as c_uchar) > 0x7e {
                len += 4;
            } else {
                len += 1;
            }
            i -= 1;
            vp = vp.add(1);
        }

        /*
         * In principle len can't overflow uint32 if the input fit in 1GB, but
         * for safety let's check rather than relying on palloc's internal
         * check.
         */
        if len > MaxAllocSize as uint64 {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg_internal!("result of bytea output conversion is too large")
            );
        }
        result = palloc(len as Size) as *mut c_char;
        rp = result;

        vp = VARDATA_ANY(vlena);
        i = VARSIZE_ANY_EXHDR(vlena) as c_int;
        while i != 0 {
            if *vp == b'\\' as c_char {
                *rp = b'\\' as c_char;
                rp = rp.add(1);
                *rp = b'\\' as c_char;
                rp = rp.add(1);
            } else if (*vp as c_uchar) < 0x20 || (*vp as c_uchar) > 0x7e {
                let mut val: c_int; /* holds unprintable chars */

                /* char to int: sign-extended where char is signed, as in C */
                val = *vp as c_int;
                *rp.add(0) = b'\\' as c_char;
                *rp.add(3) = DIG(val & 0o7) as c_char;
                val >>= 3;
                *rp.add(2) = DIG(val & 0o7) as c_char;
                val >>= 3;
                *rp.add(1) = DIG(val & 0o3) as c_char;
                rp = rp.add(4);
            } else {
                *rp = *vp;
                rp = rp.add(1);
            }
            i -= 1;
            vp = vp.add(1);
        }
    } else {
        elog!(
            ERROR,
            "unrecognized \"bytea_output\" setting: %d",
            bytea_output
        );
        /* rp = result = NULL;  keep compiler quiet: unreachable after ERROR */
    }
    *rp = b'\0' as c_char;
    CStringGetDatum(result)
}

/*
 *		bytearecv			- converts external binary format to bytea
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bytearecv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let result: *mut bytea;
    let nbytes: c_int;

    nbytes = (*buf).len.wrapping_sub((*buf).cursor);
    result = palloc(nbytes.wrapping_add(VARHDRSZ) as Size) as *mut bytea;
    SET_VARSIZE(result, nbytes.wrapping_add(VARHDRSZ) as Size);
    pq_copymsgbytes(buf, VARDATA(result) as *mut c_void, nbytes);
    PointerGetDatum(result)
}

/*
 *		byteasend			- converts bytea to binary format
 *
 * This is a special case: just copy the input...
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn byteasend(fcinfo: FunctionCallInfo) -> Datum {
    let vlena: *mut bytea = PG_GETARG_BYTEA_P_COPY(fcinfo, 0);

    PointerGetDatum(vlena)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bytea_string_agg_transfn(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(bytea_string_agg_transfn);
    let mut state: StringInfo;

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as StringInfo
    };

    /* Append the value unless null, preceding it with the delimiter. */
    if !PG_ARGISNULL(fcinfo, 1) {
        let value: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 1);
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
            /* uninitialized in the C; Rust needs a value before &raw mut */
            let mut aggcontext: MemoryContext = null_mut();
            let oldcontext: MemoryContext;

            if AggCheckCallContext(fcinfo, &raw mut aggcontext) == 0 {
                /* cannot be called directly because of internal-type argument */
                elog!(
                    ERROR,
                    "bytea_string_agg_transfn called in non-aggregate context"
                );
            }

            /*
             * Create state in aggregate context.  It'll stay there across
             * subsequent calls.
             */
            oldcontext = MemoryContextSwitchTo(aggcontext);
            state = makeStringInfo();
            MemoryContextSwitchTo(oldcontext);

            isfirst = true;
        }

        if !PG_ARGISNULL(fcinfo, 2) {
            let delim: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 2);

            appendBinaryStringInfo(
                state,
                VARDATA_ANY(delim) as *const c_void,
                VARSIZE_ANY_EXHDR(delim) as c_int,
            );
            if isfirst {
                (*state).cursor = VARSIZE_ANY_EXHDR(delim) as c_int;
            }
        }

        appendBinaryStringInfo(
            state,
            VARDATA_ANY(value) as *const c_void,
            VARSIZE_ANY_EXHDR(value) as c_int,
        );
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

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bytea_string_agg_finalfn(fcinfo: FunctionCallInfo) -> Datum {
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
        let result: *mut bytea;
        let strippedlen: c_int = (*state).len.wrapping_sub((*state).cursor);

        result = palloc(strippedlen.wrapping_add(VARHDRSZ) as Size) as *mut bytea;
        SET_VARSIZE(result, strippedlen.wrapping_add(VARHDRSZ) as Size);
        memcpy(
            VARDATA(result) as *mut c_void,
            (*state).data.offset((*state).cursor as isize) as *const c_void,
            strippedlen as usize,
        );
        PointerGetDatum(result)
    } else {
        PG_RETURN_NULL!(fcinfo);
    }
}

/*-------------------------------------------------------------
 * byteaoctetlen
 *
 * get the number of bytes contained in an instance of type 'bytea'
 *-------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn byteaoctetlen(fcinfo: FunctionCallInfo) -> Datum {
    let str: Datum = PG_GETARG_DATUM(fcinfo, 0);

    /* We need not detoast the input at all */
    /* Size - int32 is computed in Size; PG_RETURN_INT32 converts to int32 */
    Int32GetDatum(toast_raw_datum_size(str).wrapping_sub(VARHDRSZ as Size) as int32)
}

/*
 * byteacat -
 *	  takes two bytea* and returns a bytea* that is the concatenation of
 *	  the two.
 *
 * Cloned from textcat and modified as required.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn byteacat(fcinfo: FunctionCallInfo) -> Datum {
    let t1: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let t2: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 1);

    PointerGetDatum(bytea_catenate(t1, t2))
}

/*
 * byteaoverlay
 *	Replace specified substring of first string with second
 *
 * The SQL standard defines OVERLAY() in terms of substring and concatenation.
 * This code is a direct implementation of what the standard says.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn byteaoverlay(fcinfo: FunctionCallInfo) -> Datum {
    let t1: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let t2: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 1);
    let sp: c_int = PG_GETARG_INT32(fcinfo, 2); /* substring start position */
    let sl: c_int = PG_GETARG_INT32(fcinfo, 3); /* substring length */

    PointerGetDatum(bytea_overlay(t1, t2, sp, sl))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn byteaoverlay_no_len(fcinfo: FunctionCallInfo) -> Datum {
    let t1: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let t2: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 1);
    let sp: c_int = PG_GETARG_INT32(fcinfo, 2); /* substring start position */
    let sl: c_int;

    sl = VARSIZE_ANY_EXHDR(t2) as c_int; /* defaults to length(t2) */
    PointerGetDatum(bytea_overlay(t1, t2, sp, sl))
}

/*
 * bytea_substr()
 * Return a substring starting at the specified position.
 * Cloned from text_substr and modified as required.
 *
 * Input:
 *	- string
 *	- starting position (is one-based)
 *	- string length (optional)
 *
 * If the starting position is zero or less, then return from the start of the string
 * adjusting the length to be consistent with the "negative start" per SQL.
 * If the length is less than zero, an ERROR is thrown. If no third argument
 * (length) is provided, the length to the end of the string is assumed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bytea_substr(fcinfo: FunctionCallInfo) -> Datum {
    PointerGetDatum(bytea_substring(
        PG_GETARG_DATUM(fcinfo, 0),
        PG_GETARG_INT32(fcinfo, 1),
        PG_GETARG_INT32(fcinfo, 2),
        false,
    ))
}

/*
 * bytea_substr_no_len -
 *	  Wrapper to avoid opr_sanity failure due to
 *	  one function accepting a different number of args.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bytea_substr_no_len(fcinfo: FunctionCallInfo) -> Datum {
    PointerGetDatum(bytea_substring(
        PG_GETARG_DATUM(fcinfo, 0),
        PG_GETARG_INT32(fcinfo, 1),
        -1,
        true,
    ))
}

/*
 * bit_count
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bytea_bit_count(fcinfo: FunctionCallInfo) -> Datum {
    let t1: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);

    /* the Size length is converted to int for pg_popcount()'s parameter */
    Int64GetDatum(pg_popcount(VARDATA_ANY(t1), VARSIZE_ANY_EXHDR(t1) as c_int) as int64)
}

/*
 * byteapos -
 *	  Return the position of the specified substring.
 *	  Implements the SQL POSITION() function.
 * Cloned from textpos and modified as required.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn byteapos(fcinfo: FunctionCallInfo) -> Datum {
    let t1: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let t2: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 1);
    let mut pos: c_int;
    let px: c_int;
    let mut p: c_int;
    let len1: c_int;
    let len2: c_int;
    let mut p1: *mut c_char;
    let p2: *mut c_char;

    len1 = VARSIZE_ANY_EXHDR(t1) as c_int;
    len2 = VARSIZE_ANY_EXHDR(t2) as c_int;

    if len2 <= 0 {
        return Int32GetDatum(1); /* result for empty pattern */
    }

    p1 = VARDATA_ANY(t1);
    p2 = VARDATA_ANY(t2);

    pos = 0;
    px = len1.wrapping_sub(len2);
    p = 0;
    while p <= px {
        if (*p2 == *p1) && (memcmp(p1 as *const c_void, p2 as *const c_void, len2 as usize) == 0) {
            pos = p + 1;
            break;
        }
        p1 = p1.add(1);
        p += 1;
    }

    Int32GetDatum(pos)
}

/*-------------------------------------------------------------
 * byteaGetByte
 *
 * this routine treats "bytea" as an array of bytes.
 * It returns the Nth byte (a number between 0 and 255).
 *-------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn byteaGetByte(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(byteaGetByte);
    let v: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let n: int32 = PG_GETARG_INT32(fcinfo, 1);
    let len: c_int;
    let byte: c_int;

    len = VARSIZE_ANY_EXHDR(v) as c_int;

    if n < 0 || n >= len {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
            errmsg!("index %d out of valid range, 0..%d", n, len.wrapping_sub(1))
        );
    }

    byte = *(VARDATA_ANY(v) as *mut c_uchar).offset(n as isize) as c_int;

    Int32GetDatum(byte)
}

/*-------------------------------------------------------------
 * byteaGetBit
 *
 * This routine treats a "bytea" type like an array of bits.
 * It returns the value of the Nth bit (0 or 1).
 *
 *-------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn byteaGetBit(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(byteaGetBit);
    let v: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let n: int64 = PG_GETARG_INT64(fcinfo, 1);
    let byteNo: c_int;
    let bitNo: c_int;
    let len: c_int;
    let byte: c_int;

    len = VARSIZE_ANY_EXHDR(v) as c_int;

    if n < 0 || n >= (len as int64).wrapping_mul(8) {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
            errmsg!(
                "index %lld out of valid range, 0..%lld",
                n,
                (len as int64).wrapping_mul(8).wrapping_sub(1)
            )
        );
    }

    /* n/8 is now known < len, so safe to cast to int */
    byteNo = (n / 8) as c_int;
    bitNo = (n % 8) as c_int;

    byte = *(VARDATA_ANY(v) as *mut c_uchar).offset(byteNo as isize) as c_int;

    if byte & (1 << bitNo) != 0 {
        Int32GetDatum(1)
    } else {
        Int32GetDatum(0)
    }
}

/*-------------------------------------------------------------
 * byteaSetByte
 *
 * Given an instance of type 'bytea' creates a new one with
 * the Nth byte set to the given value.
 *
 *-------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn byteaSetByte(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(byteaSetByte);
    let res: *mut bytea = PG_GETARG_BYTEA_P_COPY(fcinfo, 0);
    let n: int32 = PG_GETARG_INT32(fcinfo, 1);
    let newByte: int32 = PG_GETARG_INT32(fcinfo, 2);
    let len: c_int;

    /* Size - int32 is computed in Size, then converted to int */
    len = VARSIZE(res).wrapping_sub(VARHDRSZ as Size) as c_int;

    if n < 0 || n >= len {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
            errmsg!("index %d out of valid range, 0..%d", n, len.wrapping_sub(1))
        );
    }

    /*
     * Now set the byte.
     */
    *(VARDATA(res) as *mut c_uchar).offset(n as isize) = newByte as c_uchar;

    PointerGetDatum(res)
}

/*-------------------------------------------------------------
 * byteaSetBit
 *
 * Given an instance of type 'bytea' creates a new one with
 * the Nth bit set to the given value.
 *
 *-------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn byteaSetBit(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(byteaSetBit);
    let res: *mut bytea = PG_GETARG_BYTEA_P_COPY(fcinfo, 0);
    let n: int64 = PG_GETARG_INT64(fcinfo, 1);
    let newBit: int32 = PG_GETARG_INT32(fcinfo, 2);
    let len: c_int;
    let oldByte: c_int;
    let newByte: c_int;
    let byteNo: c_int;
    let bitNo: c_int;

    /* Size - int32 is computed in Size, then converted to int */
    len = VARSIZE(res).wrapping_sub(VARHDRSZ as Size) as c_int;

    if n < 0 || n >= (len as int64).wrapping_mul(8) {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
            errmsg!(
                "index %lld out of valid range, 0..%lld",
                n,
                (len as int64).wrapping_mul(8).wrapping_sub(1)
            )
        );
    }

    /* n/8 is now known < len, so safe to cast to int */
    byteNo = (n / 8) as c_int;
    bitNo = (n % 8) as c_int;

    /*
     * sanity check!
     */
    if newBit != 0 && newBit != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("new bit must be 0 or 1")
        );
    }

    /*
     * Update the byte.
     */
    oldByte = *(VARDATA(res) as *mut c_uchar).offset(byteNo as isize) as c_int;

    if newBit == 0 {
        newByte = oldByte & (!(1 << bitNo));
    } else {
        newByte = oldByte | (1 << bitNo);
    }

    *(VARDATA(res) as *mut c_uchar).offset(byteNo as isize) = newByte as c_uchar;

    PointerGetDatum(res)
}

/*
 * Return reversed bytea
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bytea_reverse(fcinfo: FunctionCallInfo) -> Datum {
    let v: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let mut p: *const c_char = VARDATA_ANY(v);
    let len: c_int = VARSIZE_ANY_EXHDR(v) as c_int;
    let endp: *const c_char = p.offset(len as isize);
    let result: *mut bytea = palloc(len.wrapping_add(VARHDRSZ) as Size) as *mut bytea;
    let mut dst: *mut c_char = VARDATA(result).offset(len as isize);

    SET_VARSIZE(result, len.wrapping_add(VARHDRSZ) as Size);

    while p < endp {
        dst = dst.sub(1);
        *dst = *p;
        p = p.add(1);
    }

    PointerGetDatum(result)
}

/*****************************************************************************
 *	Comparison Functions used for bytea
 *
 * Note: btree indexes need these routines not to leak memory; therefore,
 * be careful to free working copies of toasted datums.  Most places don't
 * need to be so careful.
 *****************************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn byteaeq(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Datum = PG_GETARG_DATUM(fcinfo, 0);
    let arg2: Datum = PG_GETARG_DATUM(fcinfo, 1);
    let result: bool;
    let len1: Size;
    let len2: Size;

    /*
     * We can use a fast path for unequal lengths, which might save us from
     * having to detoast one or both values.
     */
    len1 = toast_raw_datum_size(arg1);
    len2 = toast_raw_datum_size(arg2);
    if len1 != len2 {
        result = false;
    } else {
        let barg1: *mut bytea = DatumGetByteaPP(arg1);
        let barg2: *mut bytea = DatumGetByteaPP(arg2);

        result = memcmp(
            VARDATA_ANY(barg1) as *const c_void,
            VARDATA_ANY(barg2) as *const c_void,
            len1.wrapping_sub(VARHDRSZ as Size),
        ) == 0;

        PG_FREE_IF_COPY(fcinfo, barg1, 0);
        PG_FREE_IF_COPY(fcinfo, barg2, 1);
    }

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn byteane(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Datum = PG_GETARG_DATUM(fcinfo, 0);
    let arg2: Datum = PG_GETARG_DATUM(fcinfo, 1);
    let result: bool;
    let len1: Size;
    let len2: Size;

    /*
     * We can use a fast path for unequal lengths, which might save us from
     * having to detoast one or both values.
     */
    len1 = toast_raw_datum_size(arg1);
    len2 = toast_raw_datum_size(arg2);
    if len1 != len2 {
        result = true;
    } else {
        let barg1: *mut bytea = DatumGetByteaPP(arg1);
        let barg2: *mut bytea = DatumGetByteaPP(arg2);

        result = memcmp(
            VARDATA_ANY(barg1) as *const c_void,
            VARDATA_ANY(barg2) as *const c_void,
            len1.wrapping_sub(VARHDRSZ as Size),
        ) != 0;

        PG_FREE_IF_COPY(fcinfo, barg1, 0);
        PG_FREE_IF_COPY(fcinfo, barg2, 1);
    }

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bytealt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let arg2: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 1);
    let len1: c_int;
    let len2: c_int;
    let cmp: c_int;

    len1 = VARSIZE_ANY_EXHDR(arg1) as c_int;
    len2 = VARSIZE_ANY_EXHDR(arg2) as c_int;

    cmp = memcmp(
        VARDATA_ANY(arg1) as *const c_void,
        VARDATA_ANY(arg2) as *const c_void,
        Min(len1, len2) as usize,
    );

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum((cmp < 0) || ((cmp == 0) && (len1 < len2)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn byteale(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let arg2: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 1);
    let len1: c_int;
    let len2: c_int;
    let cmp: c_int;

    len1 = VARSIZE_ANY_EXHDR(arg1) as c_int;
    len2 = VARSIZE_ANY_EXHDR(arg2) as c_int;

    cmp = memcmp(
        VARDATA_ANY(arg1) as *const c_void,
        VARDATA_ANY(arg2) as *const c_void,
        Min(len1, len2) as usize,
    );

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum((cmp < 0) || ((cmp == 0) && (len1 <= len2)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn byteagt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let arg2: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 1);
    let len1: c_int;
    let len2: c_int;
    let cmp: c_int;

    len1 = VARSIZE_ANY_EXHDR(arg1) as c_int;
    len2 = VARSIZE_ANY_EXHDR(arg2) as c_int;

    cmp = memcmp(
        VARDATA_ANY(arg1) as *const c_void,
        VARDATA_ANY(arg2) as *const c_void,
        Min(len1, len2) as usize,
    );

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum((cmp > 0) || ((cmp == 0) && (len1 > len2)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn byteage(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let arg2: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 1);
    let len1: c_int;
    let len2: c_int;
    let cmp: c_int;

    len1 = VARSIZE_ANY_EXHDR(arg1) as c_int;
    len2 = VARSIZE_ANY_EXHDR(arg2) as c_int;

    cmp = memcmp(
        VARDATA_ANY(arg1) as *const c_void,
        VARDATA_ANY(arg2) as *const c_void,
        Min(len1, len2) as usize,
    );

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    BoolGetDatum((cmp > 0) || ((cmp == 0) && (len1 >= len2)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn byteacmp(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let arg2: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 1);
    let len1: c_int;
    let len2: c_int;
    let mut cmp: c_int;

    len1 = VARSIZE_ANY_EXHDR(arg1) as c_int;
    len2 = VARSIZE_ANY_EXHDR(arg2) as c_int;

    cmp = memcmp(
        VARDATA_ANY(arg1) as *const c_void,
        VARDATA_ANY(arg2) as *const c_void,
        Min(len1, len2) as usize,
    );
    if (cmp == 0) && (len1 != len2) {
        cmp = if len1 < len2 { -1 } else { 1 };
    }

    PG_FREE_IF_COPY(fcinfo, arg1, 0);
    PG_FREE_IF_COPY(fcinfo, arg2, 1);

    Int32GetDatum(cmp)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bytea_larger(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let arg2: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 1);
    let result: *mut bytea;
    let len1: c_int;
    let len2: c_int;
    let cmp: c_int;

    len1 = VARSIZE_ANY_EXHDR(arg1) as c_int;
    len2 = VARSIZE_ANY_EXHDR(arg2) as c_int;

    cmp = memcmp(
        VARDATA_ANY(arg1) as *const c_void,
        VARDATA_ANY(arg2) as *const c_void,
        Min(len1, len2) as usize,
    );
    result = if (cmp > 0) || ((cmp == 0) && (len1 > len2)) {
        arg1
    } else {
        arg2
    };

    PointerGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bytea_smaller(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let arg2: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 1);
    let result: *mut bytea;
    let len1: c_int;
    let len2: c_int;
    let cmp: c_int;

    len1 = VARSIZE_ANY_EXHDR(arg1) as c_int;
    len2 = VARSIZE_ANY_EXHDR(arg2) as c_int;

    cmp = memcmp(
        VARDATA_ANY(arg1) as *const c_void,
        VARDATA_ANY(arg2) as *const c_void,
        Min(len1, len2) as usize,
    );
    result = if (cmp < 0) || ((cmp == 0) && (len1 < len2)) {
        arg1
    } else {
        arg2
    };

    PointerGetDatum(result)
}

/*
 * sortsupport comparison func
 *
 * Static in the C, but stored in a C function pointer, so it has the C ABI.
 * Likewise bytea_abbrev_convert and bytea_abbrev_abort.
 */
#[allow(unused_variables)]
unsafe extern "C" fn byteafastcmp(x: Datum, y: Datum, ssup: SortSupport) -> c_int {
    let arg1: *mut bytea = DatumGetByteaPP(x);
    let arg2: *mut bytea = DatumGetByteaPP(y);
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
 * Conversion routine for sortsupport.  Converts original to abbreviated key
 * representation.  Our encoding strategy is simple -- pack the first 8 bytes
 * of the bytea data into a Datum (on little-endian machines, the bytes are
 * stored in reverse order), and treat it as an unsigned integer.
 */
unsafe extern "C" fn bytea_abbrev_convert(original: Datum, ssup: SortSupport) -> Datum {
    let max_prefix_bytes: usize = size_of::<Datum>();
    let bss: *mut ByteaSortSupport = (*ssup).ssup_extra as *mut ByteaSortSupport;
    let authoritative: *mut bytea = DatumGetByteaPP(original);
    let authoritative_data: *mut c_char = VARDATA_ANY(authoritative);
    /* uninitialized in the C; Rust needs a value before &raw mut */
    let mut res: Datum = 0;
    let pres: *mut c_char;
    let len: c_int;
    let mut hash: uint32;

    pres = (&raw mut res) as *mut c_char;

    /* memset(), so any non-overwritten bytes are NUL */
    memset(pres as *mut c_void, 0, max_prefix_bytes);
    len = VARSIZE_ANY_EXHDR(authoritative) as c_int;

    /*
     * Short byteas will have terminating NUL bytes in the abbreviated datum.
     * Abbreviated comparison need not make a distinction between these NUL
     * bytes, and NUL bytes representing actual NULs in the authoritative
     * representation.
     *
     * Hopefully a comparison at or past one abbreviated key's terminating NUL
     * byte will resolve the comparison without consulting the authoritative
     * representation; specifically, some later non-NUL byte in the longer
     * bytea can resolve the comparison against a subsequent terminating NUL
     * in the shorter bytea.  There will usually be what is effectively a
     * "length-wise" resolution there and then.
     *
     * If that doesn't work out -- if all bytes in the longer bytea positioned
     * at or past the offset of the smaller bytea (first) terminating NUL are
     * actually representative of NUL bytes in the authoritative binary bytea
     * (perhaps with some *terminating* NUL bytes towards the end of the
     * longer bytea iff it happens to still be small) -- then an authoritative
     * tie-breaker will happen, and do the right thing: explicitly consider
     * bytea length.
     */
    /* Min(int, size_t) compares and yields size_t */
    memcpy(
        pres as *mut c_void,
        authoritative_data as *const c_void,
        Min(len as usize, max_prefix_bytes),
    );

    /*
     * Maintain approximate cardinality of both abbreviated keys and original,
     * authoritative keys using HyperLogLog.  Used as cheap insurance against
     * the worst case, where we do many string abbreviations for no saving in
     * full memcmp()-based comparisons.  These statistics are used by
     * bytea_abbrev_abort().
     *
     * First, Hash key proper, or a significant fraction of it.  Mix in length
     * in order to compensate for cases where differences are past
     * PG_CACHE_LINE_SIZE bytes, so as to limit the overhead of hashing.
     */
    hash = DatumGetUInt32(hash_any(
        authoritative_data as *const c_uchar,
        Min(len, PG_CACHE_LINE_SIZE),
    ));

    if len > PG_CACHE_LINE_SIZE {
        hash ^= DatumGetUInt32(hash_uint32(len as uint32));
    }

    addHyperLogLog(&raw mut (*bss).full_card, hash);

    /* Hash abbreviated key */
    {
        let tmp: uint32;

        tmp = DatumGetUInt32(res) ^ (DatumGetUInt64(res) >> 32) as uint32;
        hash = DatumGetUInt32(hash_uint32(tmp));
    }

    addHyperLogLog(&raw mut (*bss).abbr_card, hash);

    /*
     * Byteswap on little-endian machines.
     *
     * This is needed so that ssup_datum_unsigned_cmp() works correctly on all
     * platforms.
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
 *
 * This is based on varstr_abbrev_abort(), but some comments have been elided
 * for brevity. See there for more details.
 */
unsafe extern "C" fn bytea_abbrev_abort(memtupcount: c_int, ssup: SortSupport) -> bool {
    pg_func!(bytea_abbrev_abort);
    let bss: *mut ByteaSortSupport = (*ssup).ssup_extra as *mut ByteaSortSupport;
    let mut abbrev_distinct: f64;
    let mut key_distinct: f64;

    Assert!((*ssup).abbreviate);

    /* Have a little patience */
    if memtupcount < 100 {
        return false;
    }

    abbrev_distinct = estimateHyperLogLog(&raw mut (*bss).abbr_card);
    key_distinct = estimateHyperLogLog(&raw mut (*bss).full_card);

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

    if trace_sort {
        let norm_abbrev_card: f64 = abbrev_distinct / memtupcount as f64;

        elog!(
            LOG,
            "bytea_abbrev: abbrev_distinct after %d: %f (key_distinct: %f, norm_abbrev_card: %f, prop_card: %f)",
            memtupcount,
            abbrev_distinct,
            key_distinct,
            norm_abbrev_card,
            (*bss).prop_card
        );
    }

    /*
     * If the number of distinct abbreviated keys approximately matches the
     * number of distinct original keys, continue with abbreviation.
     */
    if abbrev_distinct > key_distinct * (*bss).prop_card {
        /*
         * Decay required cardinality aggressively after 10,000 tuples.
         */
        if memtupcount > 10000 {
            (*bss).prop_card *= 0.65;
        }

        return false;
    }

    /*
     * Abort abbreviation strategy.
     */
    if trace_sort {
        elog!(
            LOG,
            "bytea_abbrev: aborted abbreviation at %d (abbrev_distinct: %f, key_distinct: %f, prop_card: %f)",
            memtupcount,
            abbrev_distinct,
            key_distinct,
            (*bss).prop_card
        );
    }

    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bytea_sortsupport(fcinfo: FunctionCallInfo) -> Datum {
    let ssup: SortSupport = PG_GETARG_POINTER(fcinfo, 0) as SortSupport;
    let oldcontext: MemoryContext;

    oldcontext = MemoryContextSwitchTo((*ssup).ssup_cxt);

    (*ssup).comparator = Some(byteafastcmp);

    /*
     * Set up abbreviation support if requested.
     */
    if (*ssup).abbreviate {
        let bss: *mut ByteaSortSupport;

        bss = palloc_object::<ByteaSortSupport>();
        (*bss).prop_card = 0.20;
        initHyperLogLog(&raw mut (*bss).abbr_card, 10);
        initHyperLogLog(&raw mut (*bss).full_card, 10);

        (*ssup).ssup_extra = bss as *mut c_void;
        (*ssup).abbrev_full_comparator = (*ssup).comparator;
        (*ssup).comparator = Some(ssup_datum_unsigned_cmp);
        (*ssup).abbrev_converter = Some(bytea_abbrev_convert);
        (*ssup).abbrev_abort = Some(bytea_abbrev_abort);
    }

    MemoryContextSwitchTo(oldcontext);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/* Cast bytea -> int2 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bytea_int2(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(bytea_int2);
    let v: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let len: c_int = VARSIZE_ANY_EXHDR(v) as c_int;
    let mut result: uint16;

    /* Check that the byte array is not too long */
    /* sizeof(result); int compared with size_t is converted to size_t */
    if len as usize > size_of::<uint16>() {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("smallint out of range")
        );
    }

    /* Convert it to an integer; most significant bytes come first */
    result = 0;
    let mut i: c_int = 0;
    while i < len {
        result <<= BITS_PER_BYTE;
        result |= *(VARDATA_ANY(v) as *mut c_uchar).offset(i as isize) as uint16;
        i += 1;
    }

    Int16GetDatum(result as int16)
}

/* Cast bytea -> int4 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bytea_int4(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(bytea_int4);
    let v: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let len: c_int = VARSIZE_ANY_EXHDR(v) as c_int;
    let mut result: uint32;

    /* Check that the byte array is not too long */
    /* sizeof(result); int compared with size_t is converted to size_t */
    if len as usize > size_of::<uint32>() {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("integer out of range")
        );
    }

    /* Convert it to an integer; most significant bytes come first */
    result = 0;
    let mut i: c_int = 0;
    while i < len {
        result <<= BITS_PER_BYTE;
        result |= *(VARDATA_ANY(v) as *mut c_uchar).offset(i as isize) as uint32;
        i += 1;
    }

    Int32GetDatum(result as int32)
}

/* Cast bytea -> int8 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bytea_int8(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(bytea_int8);
    let v: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let len: c_int = VARSIZE_ANY_EXHDR(v) as c_int;
    let mut result: uint64;

    /* Check that the byte array is not too long */
    /* sizeof(result); int compared with size_t is converted to size_t */
    if len as usize > size_of::<uint64>() {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }

    /* Convert it to an integer; most significant bytes come first */
    result = 0;
    let mut i: c_int = 0;
    while i < len {
        result <<= BITS_PER_BYTE;
        result |= *(VARDATA_ANY(v) as *mut c_uchar).offset(i as isize) as uint64;
        i += 1;
    }

    Int64GetDatum(result as int64)
}

/* Cast int2 -> bytea; can just use int2send() */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2_bytea(fcinfo: FunctionCallInfo) -> Datum {
    int2send(fcinfo)
}

/* Cast int4 -> bytea; can just use int4send() */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4_bytea(fcinfo: FunctionCallInfo) -> Datum {
    int4send(fcinfo)
}

/* Cast int8 -> bytea; can just use int8send() */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8_bytea(fcinfo: FunctionCallInfo) -> Datum {
    int8send(fcinfo)
}

/* Cast bytea -> uuid */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bytea_uuid(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(bytea_uuid);
    let v: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let len: c_int = VARSIZE_ANY_EXHDR(v) as c_int;
    let uuid: *mut pg_uuid_t;

    if len != UUID_LEN {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
            errmsg!("invalid input length for type %s", c"uuid"),
            errdetail!("Expected %d bytes, got %d.", UUID_LEN, len)
        );
    }

    uuid = palloc_object::<pg_uuid_t>();
    memcpy(
        (&raw mut (*uuid).data) as *mut c_void,
        VARDATA_ANY(v) as *const c_void,
        UUID_LEN as usize,
    );
    UUIDPGetDatum(uuid)
}

/* Cast uuid -> bytea; can just use uuid_send() */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uuid_bytea(fcinfo: FunctionCallInfo) -> Datum {
    uuid_send(fcinfo)
}
