/*-----------------------------------------------------------------------
 * ascii.rs
 *	 The PostgreSQL routine for string to ascii conversion.
 *
 *	 Portions Copyright (c) 1999-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/ascii.rs
 *
 * Ported from ascii.c.
 *
 *-----------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar};

use pg_sys::*;

pg_check_decl!(to_ascii_encname(_));
pg_check_decl!(to_ascii_enc(_));
pg_check_decl!(to_ascii_default(_));
pg_check_decl!(ascii_safe_strlcpy(_, _, _));

/* ----------
 * to_ascii
 * ----------
 */
unsafe fn pg_to_ascii(
    src: *mut c_uchar,
    src_end: *mut c_uchar,
    mut dest: *mut c_uchar,
    enc: c_int,
) {
    pg_func!(pg_to_ascii);
    let mut x: *mut c_uchar;
    let ascii: *const c_uchar;
    let range: c_int;

    /*
     * relevant start for an encoding
     */
    const RANGE_128: c_int = 128;
    const RANGE_160: c_int = 160;

    if enc == PG_LATIN1 as c_int {
        /*
         * ISO-8859-1 <range: 160 -- 255>
         */
        ascii = c"  cL Y  \"Ca  -R     'u .,      ?AAAAAAACEEEEIIII NOOOOOxOUUUUYTBaaaaaaaceeeeiiii nooooo/ouuuuyty".as_ptr() as *const c_uchar;
        range = RANGE_160;
    } else if enc == PG_LATIN2 as c_int {
        /*
         * ISO-8859-2 <range: 160 -- 255>
         */
        ascii = c" A L LS \"SSTZ-ZZ a,l'ls ,sstz\"zzRAAAALCCCEEEEIIDDNNOOOOxRUUUUYTBraaaalccceeeeiiddnnoooo/ruuuuyt.".as_ptr() as *const c_uchar;
        range = RANGE_160;
    } else if enc == PG_LATIN9 as c_int {
        /*
         * ISO-8859-15 <range: 160 -- 255>
         */
        ascii = c"  cL YS sCa  -R     Zu .z   EeY?AAAAAAACEEEEIIII NOOOOOxOUUUUYTBaaaaaaaceeeeiiii nooooo/ouuuuyty".as_ptr() as *const c_uchar;
        range = RANGE_160;
    } else if enc == PG_WIN1250 as c_int {
        /*
         * Window CP1250 <range: 128 -- 255>
         */
        ascii = c"  ' \"    %S<STZZ `'\"\".--  s>stzz   L A  \"CS  -RZ  ,l'u .,as L\"lzRAAAALCCCEEEEIIDDNNOOOOxRUUUUYTBraaaalccceeeeiiddnnoooo/ruuuuyt ".as_ptr() as *const c_uchar;
        range = RANGE_128;
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "encoding conversion from %s to ASCII not supported",
                pg_encoding_to_char(enc)
            )
        );
        /* return; -- keep compiler quiet; ereport!(ERROR) does not return */
    }

    /*
     * Encode
     */
    x = src;
    while x < src_end {
        if (*x as c_int) < 128 {
            *dest = *x;
            dest = dest.add(1);
        } else if (*x as c_int) < range {
            *dest = b' ' as c_uchar; /* bogus 128 to 'range' */
            dest = dest.add(1);
        } else {
            *dest = *ascii.offset((*x as c_int - range) as isize);
            dest = dest.add(1);
        }
        x = x.add(1);
    }
}

/* ----------
 * encode text
 *
 * The text datum is overwritten in-place, therefore this coding method
 * cannot support conversions that change the string length!
 * ----------
 */
unsafe fn encode_to_ascii(data: *mut text, enc: c_int) -> *mut text {
    pg_to_ascii(
        VARDATA(data) as *mut c_uchar,             /* src */
        (data as *mut c_uchar).add(VARSIZE(data)), /* src end */
        VARDATA(data) as *mut c_uchar,             /* dest */
        enc,                                       /* encoding */
    );

    data
}

/* ----------
 * convert to ASCII - enc is set as 'name' arg.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_ascii_encname(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(to_ascii_encname);
    let data: *mut text = PG_GETARG_TEXT_P_COPY(fcinfo, 0);
    /* NameStr(*X) is X->data */
    let encname: *mut c_char = (&raw mut (*PG_GETARG_NAME(fcinfo, 1)).data).cast::<c_char>();
    let enc: c_int = pg_char_to_encoding(encname);

    if enc < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("%s is not a valid encoding name", encname)
        );
    }

    PointerGetDatum(encode_to_ascii(data, enc))
}

/* ----------
 * convert to ASCII - enc is set as int4
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_ascii_enc(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(to_ascii_enc);
    let data: *mut text = PG_GETARG_TEXT_P_COPY(fcinfo, 0);
    let enc: c_int = PG_GETARG_INT32(fcinfo, 1);

    if !PG_VALID_ENCODING(enc) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("%d is not a valid encoding code", enc)
        );
    }

    PointerGetDatum(encode_to_ascii(data, enc))
}

/* ----------
 * convert to ASCII - current enc is DatabaseEncoding
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_ascii_default(fcinfo: FunctionCallInfo) -> Datum {
    let data: *mut text = PG_GETARG_TEXT_P_COPY(fcinfo, 0);
    let enc: c_int = GetDatabaseEncoding();

    PointerGetDatum(encode_to_ascii(data, enc))
}

/* ----------
 * Copy a string in an arbitrary backend-safe encoding, converting it to a
 * valid ASCII string by replacing non-ASCII bytes with '?'.  Otherwise the
 * behavior is identical to strlcpy(), except that we don't bother with a
 * return value.
 *
 * This must not trigger ereport(ERROR), as it is called in postmaster.
 * ----------
 */
#[unsafe(no_mangle)]
#[allow(clippy::if_same_then_else)] /* the C has two branches that both store ch */
pub unsafe extern "C" fn ascii_safe_strlcpy(
    mut dest: *mut c_char,
    mut src: *const c_char,
    mut destsiz: usize,
) {
    if destsiz == 0 {
        /* corner case: no room for trailing nul */
        return;
    }

    /* while (--destsiz > 0); destsiz is at least 1 before each decrement */
    loop {
        destsiz -= 1;
        if destsiz == 0 {
            break;
        }

        /* use unsigned char here to avoid compiler warning */
        let ch: c_uchar = *src as c_uchar;
        src = src.add(1);

        if ch as c_int == b'\0' as c_int {
            break;
        }
        /* Keep printable ASCII characters */
        if 32 <= ch as c_int && ch as c_int <= 127 {
            *dest = ch as c_char;
        }
        /* White-space is also OK */
        else if ch as c_int == b'\n' as c_int
            || ch as c_int == b'\r' as c_int
            || ch as c_int == b'\t' as c_int
        {
            *dest = ch as c_char;
        }
        /* Everything else is replaced with '?' */
        else {
            *dest = b'?' as c_char;
        }
        dest = dest.add(1);
    }

    *dest = b'\0' as c_char;
}
