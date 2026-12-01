/*-------------------------------------------------------------------------
 *
 * encode.rs
 *	  Various data encoding/decoding things.
 *
 * Copyright (c) 2001-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/encode.rs
 *
 * Ported from encode.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar};
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(binary_encode(_));
pg_check_decl!(binary_decode(_));
pg_check_decl!(hex_encode(_, _, _));
pg_check_decl!(hex_decode(_, _, _));
pg_check_decl!(hex_decode_safe(_, _, _, _));

/*
 * Encoding conversion API.
 * encode_len() and decode_len() compute the amount of space needed, while
 * encode() and decode() perform the actual conversions.  It is okay for
 * the _len functions to return an overestimate, but not an underestimate.
 * (Having said that, large overestimates could cause unnecessary errors,
 * so it's better to get it right.)  The conversion routines write to the
 * buffer at *res and return the true length of their output.
 */
/*
 * The members are C function pointers, as in the C, since two of the
 * functions stored in them (hex_encode, hex_decode) are exported with the C
 * ABI.  The static functions stored here are therefore declared
 * `extern "C"` as well.  The members are Options because the terminating
 * entry of enclist[] holds NULLs.
 */
#[repr(C)]
struct pg_encoding {
    encode_len: Option<unsafe extern "C" fn(data: *const c_char, dlen: usize) -> uint64>,
    decode_len: Option<unsafe extern "C" fn(data: *const c_char, dlen: usize) -> uint64>,
    encode:
        Option<unsafe extern "C" fn(data: *const c_char, dlen: usize, res: *mut c_char) -> uint64>,
    decode:
        Option<unsafe extern "C" fn(data: *const c_char, dlen: usize, res: *mut c_char) -> uint64>,
}

/*
 * SQL functions.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn binary_encode(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(binary_encode);
    let data: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let name: Datum = PG_GETARG_DATUM(fcinfo, 1);
    let result: *mut text;
    let namebuf: *mut c_char;
    let dataptr: *mut c_char;
    let datalen: usize;
    let resultlen: uint64;
    let res: uint64;
    let enc: *const pg_encoding;

    namebuf = TextDatumGetCString(name);

    enc = pg_find_encoding(namebuf);
    if enc.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("unrecognized encoding: \"%s\"", namebuf),
            errhint!(
                "Valid encodings are \"%s\", \"%s\", \"%s\", \"%s\", and \"%s\".",
                c"base32hex",
                c"base64",
                c"base64url",
                c"escape",
                c"hex"
            )
        );
    }

    dataptr = VARDATA_ANY(data);
    datalen = VARSIZE_ANY_EXHDR(data);

    resultlen = (*enc).encode_len.unwrap_unchecked()(dataptr, datalen);

    /*
     * resultlen possibly overflows uint32, therefore on 32-bit machines it's
     * unsafe to rely on palloc's internal check.
     */
    /* the int32 VARHDRSZ is converted to Size for the subtraction */
    if resultlen > (MaxAllocSize - VARHDRSZ as Size) as uint64 {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("result of encoding conversion is too large")
        );
    }

    /* the int32 VARHDRSZ is converted to uint64 for the sum */
    result = palloc((VARHDRSZ as uint64).wrapping_add(resultlen) as Size) as *mut text;

    res = (*enc).encode.unwrap_unchecked()(dataptr, datalen, VARDATA(result));

    /* Make this FATAL 'cause we've trodden on memory ... */
    if res > resultlen {
        elog!(FATAL, "overflow - encode estimate too small");
    }

    SET_VARSIZE(result, (VARHDRSZ as uint64).wrapping_add(res) as Size);

    /* PG_RETURN_TEXT_P() */
    PointerGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn binary_decode(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(binary_decode);
    let data: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let name: Datum = PG_GETARG_DATUM(fcinfo, 1);
    let result: *mut bytea;
    let namebuf: *mut c_char;
    let dataptr: *mut c_char;
    let datalen: usize;
    let resultlen: uint64;
    let res: uint64;
    let enc: *const pg_encoding;

    namebuf = TextDatumGetCString(name);

    enc = pg_find_encoding(namebuf);
    if enc.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("unrecognized encoding: \"%s\"", namebuf),
            errhint!(
                "Valid encodings are \"%s\", \"%s\", \"%s\", \"%s\", and \"%s\".",
                c"base32hex",
                c"base64",
                c"base64url",
                c"escape",
                c"hex"
            )
        );
    }

    dataptr = VARDATA_ANY(data);
    datalen = VARSIZE_ANY_EXHDR(data);

    resultlen = (*enc).decode_len.unwrap_unchecked()(dataptr, datalen);

    /*
     * resultlen possibly overflows uint32, therefore on 32-bit machines it's
     * unsafe to rely on palloc's internal check.
     */
    /* the int32 VARHDRSZ is converted to Size for the subtraction */
    if resultlen > (MaxAllocSize - VARHDRSZ as Size) as uint64 {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("result of decoding conversion is too large")
        );
    }

    /* the int32 VARHDRSZ is converted to uint64 for the sum */
    result = palloc((VARHDRSZ as uint64).wrapping_add(resultlen) as Size) as *mut bytea;

    res = (*enc).decode.unwrap_unchecked()(dataptr, datalen, VARDATA(result));

    /* Make this FATAL 'cause we've trodden on memory ... */
    if res > resultlen {
        elog!(FATAL, "overflow - decode estimate too small");
    }

    SET_VARSIZE(result, (VARHDRSZ as uint64).wrapping_add(res) as Size);

    /* PG_RETURN_BYTEA_P() */
    PointerGetDatum(result)
}

/*
 * HEX
 */

/*
 * port/simd.h defines USE_NO_SIMD when c.h has found neither SSE2 (x86-64)
 * nor Neon (aarch64), from the compiler's target macros.  Its
 * `#ifdef USE_NO_SIMD` is written here as
 * `cfg(not(any(target_arch = "x86_64", all(target_arch = "aarch64",
 * target_feature = "neon"))))`, and `#ifndef` as the positive form; see
 * src/pg_sys/include/port/simd.rs.
 */

/*
 * The hex expansion of each possible byte value (two chars per value).
 */
/*
 * The C array is exactly as long as the literal, with no terminating NUL.
 * The tables below are kept as bytes; each use converts to char where the C
 * reads one.
 */
static hextbl: [u8; 512] = *b"\
000102030405060708090a0b0c0d0e0f\
101112131415161718191a1b1c1d1e1f\
202122232425262728292a2b2c2d2e2f\
303132333435363738393a3b3c3d3e3f\
404142434445464748494a4b4c4d4e4f\
505152535455565758595a5b5c5d5e5f\
606162636465666768696a6b6c6d6e6f\
707172737475767778797a7b7c7d7e7f\
808182838485868788898a8b8c8d8e8f\
909192939495969798999a9b9c9d9e9f\
a0a1a2a3a4a5a6a7a8a9aaabacadaeaf\
b0b1b2b3b4b5b6b7b8b9babbbcbdbebf\
c0c1c2c3c4c5c6c7c8c9cacbcccdcecf\
d0d1d2d3d4d5d6d7d8d9dadbdcdddedf\
e0e1e2e3e4e5e6e7e8e9eaebecedeeef\
f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff";

#[rustfmt::skip]
static hexlookup: [int8; 128] = [
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, -1, -1, -1, -1, -1, -1,
    -1, 10, 11, 12, 13, 14, 15, -1, -1, -1, -1, -1, -1, -1, -1, -1,
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
    -1, 10, 11, 12, 13, 14, 15, -1, -1, -1, -1, -1, -1, -1, -1, -1,
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
];

#[inline(always)]
unsafe fn hex_encode_scalar(mut src: *const c_char, len: usize, mut dst: *mut c_char) -> uint64 {
    let end: *const c_char = src.add(len);

    while src < end {
        let usrc: c_uchar = *(src as *const c_uchar);

        /* 2 * usrc is computed in int; it is at most 510 */
        memcpy(
            dst.cast(),
            hextbl.as_ptr().add((2 * usrc as c_int) as usize).cast(),
            2,
        );
        src = src.add(1);
        dst = dst.add(2);
    }
    (len as uint64).wrapping_mul(2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hex_encode(src: *const c_char, len: usize, dst: *mut c_char) -> uint64 {
    #[cfg(not(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_feature = "neon")
    )))]
    /* USE_NO_SIMD */
    return hex_encode_scalar(src, len, dst);
    #[cfg(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_feature = "neon")
    ))]
    {
        /* size_t arithmetic, assigned to uint64 */
        let tail_idx: uint64 = (len & !(size_of::<Vector8>() - 1)) as uint64;
        let mut i: uint64;

        /*
         * This splits the high and low nibbles of each byte into separate
         * vectors, adds the vectors to a mask that converts the nibbles to their
         * equivalent ASCII bytes, and interleaves those bytes back together to
         * form the final hex-encoded string.
         */
        i = 0;
        while i < tail_idx {
            let mut srcv: MaybeUninit<Vector8> = MaybeUninit::uninit();
            let mut lo: Vector8;
            let mut hi: Vector8;
            let mut mask: Vector8;

            vector8_load(srcv.as_mut_ptr(), src.add(i as usize) as *const uint8);

            lo = vector8_and(srcv.assume_init(), vector8_broadcast(0x0f));
            mask = vector8_gt(lo, vector8_broadcast(0x9));
            /* 'a' - '0' - 10 is an int, 39, converted to uint8 */
            mask = vector8_and(
                mask,
                vector8_broadcast((b'a' as c_int - b'0' as c_int - 10) as uint8),
            );
            mask = vector8_add(mask, vector8_broadcast(b'0'));
            lo = vector8_add(lo, mask);

            hi = vector8_and(srcv.assume_init(), vector8_broadcast(0xf0));
            hi = vector8_shift_right(hi, 4);
            mask = vector8_gt(hi, vector8_broadcast(0x9));
            mask = vector8_and(
                mask,
                vector8_broadcast((b'a' as c_int - b'0' as c_int - 10) as uint8),
            );
            mask = vector8_add(mask, vector8_broadcast(b'0'));
            hi = vector8_add(hi, mask);

            vector8_store(
                dst.add((i * 2) as usize) as *mut uint8,
                vector8_interleave_low(hi, lo),
            );
            /* uint64 + size_t */
            vector8_store(
                dst.add((i * 2) as usize + size_of::<Vector8>()) as *mut uint8,
                vector8_interleave_high(hi, lo),
            );
            i += size_of::<Vector8>() as uint64;
        }

        /* size_t - uint64; i is at most len */
        let _ = hex_encode_scalar(
            src.add(i as usize),
            (len as uint64 - i) as usize,
            dst.add((i * 2) as usize),
        );

        (len as uint64).wrapping_mul(2)
    }
}

#[inline(always)]
unsafe fn get_hex(cp: *const c_char, out: *mut c_char) -> bool {
    let c: c_uchar = *cp as c_uchar;
    let mut res: c_int = -1;

    if c < 127 {
        res = hexlookup[c as usize] as c_int;
    }

    *out = res as c_char;

    res >= 0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hex_decode(src: *const c_char, len: usize, dst: *mut c_char) -> uint64 {
    hex_decode_safe(src, len, dst, null_mut())
}

#[inline(always)]
unsafe fn hex_decode_safe_scalar(
    src: *const c_char,
    len: usize,
    dst: *mut c_char,
    escontext: *mut Node,
) -> uint64 {
    pg_func!(hex_decode_safe_scalar);
    let mut s: *const c_char;
    let srcend: *const c_char;
    let mut v1: c_char = 0;
    let mut v2: c_char = 0;
    let mut p: *mut c_char;

    srcend = src.add(len);
    s = src;
    p = dst;
    while s < srcend {
        if *s == b' ' as c_char
            || *s == b'\n' as c_char
            || *s == b'\t' as c_char
            || *s == b'\r' as c_char
        {
            s = s.add(1);
            continue;
        }
        if !get_hex(s, &raw mut v1) {
            ereturn!(
                escontext,
                0,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "invalid hexadecimal digit: \"%.*s\"",
                    pg_mblen_range(s, srcend),
                    s
                )
            );
        }
        s = s.add(1);
        if s >= srcend {
            ereturn!(
                escontext,
                0,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("invalid hexadecimal data: odd number of digits")
            );
        }
        if !get_hex(s, &raw mut v2) {
            ereturn!(
                escontext,
                0,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "invalid hexadecimal digit: \"%.*s\"",
                    pg_mblen_range(s, srcend),
                    s
                )
            );
        }
        s = s.add(1);
        /* computed in int, truncated to char by the assignment */
        *p = (((v1 as c_int) << 4) | v2 as c_int) as c_char;
        p = p.add(1);
    }

    /* the ptrdiff_t is converted to uint64 */
    p.offset_from(dst) as uint64
}

/*
 * This helper converts each byte to its binary-equivalent nibble by
 * subtraction and combines them to form the return bytes (separated by zero
 * bytes).  Returns false if any input bytes are outside the expected ranges of
 * ASCII values.  Otherwise, returns true.
 */
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
#[inline(always)]
unsafe fn hex_decode_simd_helper(src: Vector8, dst: *mut Vector8) -> bool {
    let mut sub: Vector8;
    let mask_hi: Vector8 = vector8_interleave_low(vector8_broadcast(0), vector8_broadcast(0x0f));
    let mask_lo: Vector8 = vector8_interleave_low(vector8_broadcast(0x0f), vector8_broadcast(0));
    let mut tmp: Vector8;
    let ret: bool;

    /* each character constant expression is an int converted to uint8 */
    tmp = vector8_gt(vector8_broadcast((b'9' as c_int + 1) as uint8), src);
    sub = vector8_and(tmp, vector8_broadcast(b'0'));

    tmp = vector8_gt(src, vector8_broadcast((b'A' as c_int - 1) as uint8));
    tmp = vector8_and(tmp, vector8_broadcast((b'A' as c_int - 10) as uint8));
    sub = vector8_add(sub, tmp);

    tmp = vector8_gt(src, vector8_broadcast((b'a' as c_int - 1) as uint8));
    tmp = vector8_and(
        tmp,
        vector8_broadcast((b'a' as c_int - b'A' as c_int) as uint8),
    );
    sub = vector8_add(sub, tmp);

    *dst = vector8_issub(src, sub);
    ret = !vector8_has_ge(*dst, 0x10);

    tmp = vector8_and(*dst, mask_hi);
    tmp = vector8_shift_right(tmp, 8);
    *dst = vector8_and(*dst, mask_lo);
    *dst = vector8_shift_left(*dst, 4);
    *dst = vector8_or(*dst, tmp);
    ret
}
/* ! USE_NO_SIMD */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hex_decode_safe(
    src: *const c_char,
    len: usize,
    dst: *mut c_char,
    escontext: *mut Node,
) -> uint64 {
    #[cfg(not(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_feature = "neon")
    )))]
    /* USE_NO_SIMD */
    return hex_decode_safe_scalar(src, len, dst, escontext);
    #[cfg(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_feature = "neon")
    ))]
    {
        /* size_t arithmetic, assigned to uint64 */
        let tail_idx: uint64 = (len & !(size_of::<Vector8>() * 2 - 1)) as uint64;
        let mut i: uint64;
        let mut success: bool = true;

        /*
         * We must process 2 vectors at a time since the output will be half the
         * length of the input.
         */
        i = 0;
        while i < tail_idx {
            let mut srcv: MaybeUninit<Vector8> = MaybeUninit::uninit();
            let mut dstv1: MaybeUninit<Vector8> = MaybeUninit::uninit();
            let mut dstv2: MaybeUninit<Vector8> = MaybeUninit::uninit();

            vector8_load(srcv.as_mut_ptr(), src.add(i as usize) as *const uint8);
            success &= hex_decode_simd_helper(srcv.assume_init(), dstv1.as_mut_ptr());

            /* uint64 + size_t */
            vector8_load(
                srcv.as_mut_ptr(),
                src.add(i as usize + size_of::<Vector8>()) as *const uint8,
            );
            success &= hex_decode_simd_helper(srcv.assume_init(), dstv2.as_mut_ptr());

            vector8_store(
                dst.add((i / 2) as usize) as *mut uint8,
                vector8_pack_16(dstv1.assume_init(), dstv2.assume_init()),
            );
            i += (size_of::<Vector8>() * 2) as uint64;
        }

        /*
         * If something didn't look right in the vector path, try again in the
         * scalar path so that we can handle it correctly.
         */
        if !success {
            i = 0;
        }

        /* size_t - uint64; i is at most len */
        i / 2
            + hex_decode_safe_scalar(
                src.add(i as usize),
                (len as uint64 - i) as usize,
                dst.add((i / 2) as usize),
                escontext,
            )
    }
}

#[allow(unused_variables)]
unsafe extern "C" fn hex_enc_len(src: *const c_char, srclen: usize) -> uint64 {
    (srclen as uint64) << 1
}

#[allow(unused_variables)]
unsafe extern "C" fn hex_dec_len(src: *const c_char, srclen: usize) -> uint64 {
    (srclen as uint64) >> 1
}

/*
 * BASE64 and BASE64URL
 */

/* With its terminating NUL, as in the C. */
static _base64: [u8; 65] = *b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/\0";

static _base64url: [u8; 65] =
    *b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_\0";

#[rustfmt::skip]
static b64lookup: [int8; 128] = [
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, 62, -1, -1, -1, 63,
    52, 53, 54, 55, 56, 57, 58, 59, 60, 61, -1, -1, -1, -1, -1, -1,
    -1, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14,
    15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, -1, -1, -1, -1, -1,
    -1, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40,
    41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, -1, -1, -1, -1, -1,
];

/*
 * pg_base64_encode_internal
 *
 * Helper for decoding base64 or base64url.  When url is passed as true the
 * input will be encoded using base64url.  len bytes in src is encoded into
 * dst.
 */
unsafe fn pg_base64_encode_internal(
    src: *const c_char,
    len: usize,
    dst: *mut c_char,
    url: bool,
) -> uint64 {
    let mut p: *mut c_char;
    /*
     * dst + 76 may point past the end of a short output buffer; it is only
     * compared with, so it is computed with wrapping_add.
     */
    let mut lend: *mut c_char = dst.wrapping_add(76);
    let mut s: *const c_char;
    let end: *const c_char = src.add(len);
    let mut pos: c_int = 2;
    let mut buf: uint32 = 0;
    let alphabet: *const c_char = if url {
        _base64url.as_ptr().cast()
    } else {
        _base64.as_ptr().cast()
    };

    s = src;
    p = dst;

    while s < end {
        /* the unsigned char is promoted to int, shifted, converted to uint32 */
        buf |= ((*s as c_uchar as c_int) << (pos << 3)) as uint32;
        pos -= 1;
        s = s.add(1);

        /* write it out */
        if pos < 0 {
            *p = *alphabet.add(((buf >> 18) & 0x3f) as usize);
            p = p.add(1);
            *p = *alphabet.add(((buf >> 12) & 0x3f) as usize);
            p = p.add(1);
            *p = *alphabet.add(((buf >> 6) & 0x3f) as usize);
            p = p.add(1);
            *p = *alphabet.add((buf & 0x3f) as usize);
            p = p.add(1);

            pos = 2;
            buf = 0;

            if !url && p >= lend {
                *p = b'\n' as c_char;
                p = p.add(1);
                lend = p.wrapping_add(76);
            }
        }
    }

    /* Handle remaining bytes in buf */
    if pos != 2 {
        *p = *alphabet.add(((buf >> 18) & 0x3f) as usize);
        p = p.add(1);
        *p = *alphabet.add(((buf >> 12) & 0x3f) as usize);
        p = p.add(1);

        if pos == 0 {
            *p = *alphabet.add(((buf >> 6) & 0x3f) as usize);
            p = p.add(1);
            if !url {
                *p = b'=' as c_char;
                p = p.add(1);
            }
        } else if !url {
            *p = b'=' as c_char;
            p = p.add(1);
            *p = b'=' as c_char;
            p = p.add(1);
        }
    }

    /* the ptrdiff_t is converted to uint64 */
    p.offset_from(dst) as uint64
}

unsafe extern "C" fn pg_base64_encode(src: *const c_char, len: usize, dst: *mut c_char) -> uint64 {
    pg_base64_encode_internal(src, len, dst, false)
}

unsafe extern "C" fn pg_base64url_encode(
    src: *const c_char,
    len: usize,
    dst: *mut c_char,
) -> uint64 {
    pg_base64_encode_internal(src, len, dst, true)
}

/*
 * pg_base64_decode_internal
 *
 * Helper for decoding base64 or base64url. When url is passed as true the
 * input will be assumed to be encoded using base64url.
 */
#[allow(unused_assignments)] /* the C's initializer of b is never read */
unsafe fn pg_base64_decode_internal(
    src: *const c_char,
    len: usize,
    dst: *mut c_char,
    url: bool,
) -> uint64 {
    pg_func!(pg_base64_decode_internal);
    let srcend: *const c_char = src.add(len);
    let mut s: *const c_char = src;
    let mut p: *mut c_char = dst;
    let mut c: c_char;
    let mut b: c_int = 0;
    let mut buf: uint32 = 0;
    let mut pos: c_int = 0;
    let mut end: c_int = 0;

    while s < srcend {
        c = *s;
        s = s.add(1);

        if c == b' ' as c_char
            || c == b'\t' as c_char
            || c == b'\n' as c_char
            || c == b'\r' as c_char
        {
            continue;
        }

        /* convert base64url to base64 */
        if url {
            if c == b'-' as c_char {
                c = b'+' as c_char;
            } else if c == b'_' as c_char {
                c = b'/' as c_char;
            }
        }

        if c == b'=' as c_char {
            /* end sequence */
            if end == 0 {
                if pos == 2 {
                    end = 1;
                } else if pos == 3 {
                    end = 2;
                } else {
                    /* translator: %s is the name of an encoding scheme */
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                        errmsg!(
                            "unexpected \"=\" while decoding %s sequence",
                            if url { c"base64url" } else { c"base64" }
                        )
                    );
                }
            }
            b = 0;
        } else {
            b = -1;
            if c > 0 && c < 127 {
                b = b64lookup[c as c_uchar as usize] as c_int;
            }
            if b < 0 {
                /* translator: %s is the name of an encoding scheme */
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "invalid symbol \"%.*s\" found while decoding %s sequence",
                        pg_mblen_range(s.sub(1), srcend),
                        s.sub(1),
                        if url { c"base64url" } else { c"base64" }
                    )
                );
            }
        }
        /* add it to buffer */
        /* b is converted to uint32 for the sum */
        buf = (buf << 6).wrapping_add(b as uint32);
        pos += 1;
        if pos == 4 {
            *p = ((buf >> 16) & 255) as c_char;
            p = p.add(1);
            if end == 0 || end > 1 {
                *p = ((buf >> 8) & 255) as c_char;
                p = p.add(1);
            }
            if end == 0 || end > 2 {
                *p = (buf & 255) as c_char;
                p = p.add(1);
            }
            buf = 0;
            pos = 0;
        }
    }

    if url && pos == 2 {
        buf <<= 12;
        *p = ((buf >> 16) & 0xFF) as c_char;
        p = p.add(1);
    } else if url && pos == 3 {
        buf <<= 6;
        *p = ((buf >> 16) & 0xFF) as c_char;
        p = p.add(1);
        *p = ((buf >> 8) & 0xFF) as c_char;
        p = p.add(1);
    } else if pos != 0 {
        /* translator: %s is the name of an encoding scheme */
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "invalid %s end sequence",
                if url { c"base64url" } else { c"base64" }
            ),
            errhint!("Input data is missing padding, is truncated, or is otherwise corrupted.")
        );
    }

    /* the ptrdiff_t is converted to uint64 */
    p.offset_from(dst) as uint64
}

unsafe extern "C" fn pg_base64_decode(src: *const c_char, len: usize, dst: *mut c_char) -> uint64 {
    pg_base64_decode_internal(src, len, dst, false)
}

unsafe extern "C" fn pg_base64url_decode(
    src: *const c_char,
    len: usize,
    dst: *mut c_char,
) -> uint64 {
    pg_base64_decode_internal(src, len, dst, true)
}

#[allow(unused_variables)]
unsafe extern "C" fn pg_base64_enc_len(src: *const c_char, srclen: usize) -> uint64 {
    /* 3 bytes will be converted to 4, linefeed after 76 chars */
    /* 76 * 3 / 4 is an int, converted to uint64 */
    ((srclen as uint64).wrapping_add(2) / 3)
        .wrapping_mul(4)
        .wrapping_add(srclen as uint64 / (76 * 3 / 4) as uint64)
}

#[allow(unused_variables)]
unsafe extern "C" fn pg_base64_dec_len(src: *const c_char, srclen: usize) -> uint64 {
    (srclen as uint64).wrapping_mul(3) >> 2
}

#[allow(unused_variables)]
unsafe extern "C" fn pg_base64url_enc_len(src: *const c_char, srclen: usize) -> uint64 {
    /*
     * Unlike standard base64, base64url doesn't use padding characters when
     * the input length is not divisible by 3
     */
    /* computed in size_t, converted to uint64 */
    (srclen.wrapping_add(2) / 3).wrapping_mul(4) as uint64
}

#[allow(unused_variables)]
#[allow(clippy::manual_is_multiple_of)] /* the C's % */
unsafe extern "C" fn pg_base64url_dec_len(src: *const c_char, srclen: usize) -> uint64 {
    /*
     * For base64, each 4 characters of input produce at most 3 bytes of
     * output.  For base64url without padding, we need to round up to the
     * nearest 4
     */
    let mut adjusted_len: usize = srclen;

    if srclen % 4 != 0 {
        adjusted_len = adjusted_len.wrapping_add(4 - (srclen % 4));
    }

    /* computed in size_t, converted to uint64 */
    (adjusted_len.wrapping_mul(3) / 4) as uint64
}

/*
 * Escape
 * Minimally escape bytea to text.
 * De-escape text to bytea.
 *
 * We must escape zero bytes and high-bit-set bytes to avoid generating
 * text that might be invalid in the current encoding, or that might
 * change to something else if passed through an encoding conversion
 * (leading to failing to de-escape to the original bytea value).
 * Also of course backslash itself has to be escaped.
 *
 * De-escaping processes \\ and any \### octal
 */

/*
 * #define VAL(CH)			((CH) - '0')
 *
 * Applied only to a char, which is promoted to int.
 */
#[inline(always)]
fn VAL(CH: c_int) -> c_int {
    CH - b'0' as c_int
}

/*
 * #define DIG(VAL)		((VAL) + '0')
 *
 * Applied only to ints (shifted and masked unsigned chars).
 */
#[inline(always)]
fn DIG(VAL: c_int) -> c_int {
    VAL + b'0' as c_int
}

unsafe extern "C" fn esc_encode(mut src: *const c_char, srclen: usize, dst: *mut c_char) -> uint64 {
    let end: *const c_char = src.add(srclen);
    let mut rp: *mut c_char = dst;
    let mut len: uint64 = 0;

    while src < end {
        let c: c_uchar = *src as c_uchar;

        if c == b'\0' || IS_HIGHBIT_SET(c as c_char) != 0 {
            *rp.add(0) = b'\\' as c_char;
            /* each DIG() is an int, truncated to char by the assignment */
            *rp.add(1) = DIG((c as c_int) >> 6) as c_char;
            *rp.add(2) = DIG(((c as c_int) >> 3) & 7) as c_char;
            *rp.add(3) = DIG(c as c_int & 7) as c_char;
            rp = rp.add(4);
            len = len.wrapping_add(4);
        } else if c == b'\\' {
            *rp.add(0) = b'\\' as c_char;
            *rp.add(1) = b'\\' as c_char;
            rp = rp.add(2);
            len = len.wrapping_add(2);
        } else {
            *rp = c as c_char;
            rp = rp.add(1);
            len = len.wrapping_add(1);
        }

        src = src.add(1);
    }

    len
}

unsafe extern "C" fn esc_decode(mut src: *const c_char, srclen: usize, dst: *mut c_char) -> uint64 {
    pg_func!(esc_decode);
    let end: *const c_char = src.add(srclen);
    let mut rp: *mut c_char = dst;
    let mut len: uint64 = 0;

    /*
     * src + 3 and src + 1 may point past end; they are only compared with
     * it, so they are computed with wrapping_add.
     */
    while src < end {
        if *src.add(0) != b'\\' as c_char {
            *rp = *src;
            rp = rp.add(1);
            src = src.add(1);
        } else if src.wrapping_add(3) < end
            && (*src.add(1) >= b'0' as c_char && *src.add(1) <= b'3' as c_char)
            && (*src.add(2) >= b'0' as c_char && *src.add(2) <= b'7' as c_char)
            && (*src.add(3) >= b'0' as c_char && *src.add(3) <= b'7' as c_char)
        {
            let mut val: c_int;

            val = VAL(*src.add(1) as c_int);
            val <<= 3;
            val += VAL(*src.add(2) as c_int);
            val <<= 3;
            /* computed in int, truncated to char by the assignment */
            *rp = (val + VAL(*src.add(3) as c_int)) as c_char;
            rp = rp.add(1);
            src = src.add(4);
        } else if src.wrapping_add(1) < end && (*src.add(1) == b'\\' as c_char) {
            *rp = b'\\' as c_char;
            rp = rp.add(1);
            src = src.add(2);
        } else {
            /*
             * One backslash, not followed by ### valid octal. Should never
             * get here, since esc_dec_len does same check.
             */
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("invalid input syntax for type %s", c"bytea")
            );
        }

        len = len.wrapping_add(1);
    }

    len
}

unsafe extern "C" fn esc_enc_len(mut src: *const c_char, srclen: usize) -> uint64 {
    let end: *const c_char = src.add(srclen);
    let mut len: uint64 = 0;

    while src < end {
        if *src == b'\0' as c_char || IS_HIGHBIT_SET(*src) != 0 {
            len = len.wrapping_add(4);
        } else if *src == b'\\' as c_char {
            len = len.wrapping_add(2);
        } else {
            len = len.wrapping_add(1);
        }

        src = src.add(1);
    }

    len
}

unsafe extern "C" fn esc_dec_len(mut src: *const c_char, srclen: usize) -> uint64 {
    pg_func!(esc_dec_len);
    let end: *const c_char = src.add(srclen);
    let mut len: uint64 = 0;

    /* see esc_decode for wrapping_add */
    while src < end {
        if *src.add(0) != b'\\' as c_char {
            src = src.add(1);
        } else if src.wrapping_add(3) < end
            && (*src.add(1) >= b'0' as c_char && *src.add(1) <= b'3' as c_char)
            && (*src.add(2) >= b'0' as c_char && *src.add(2) <= b'7' as c_char)
            && (*src.add(3) >= b'0' as c_char && *src.add(3) <= b'7' as c_char)
        {
            /*
             * backslash + valid octal
             */
            src = src.add(4);
        } else if src.wrapping_add(1) < end && (*src.add(1) == b'\\' as c_char) {
            /*
             * two backslashes = backslash
             */
            src = src.add(2);
        } else {
            /*
             * one backslash, not followed by ### valid octal
             */
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("invalid input syntax for type %s", c"bytea")
            );
        }

        len = len.wrapping_add(1);
    }
    len
}

/*
 * BASE32HEX
 */

/* With its terminating NUL, as in the C. */
static base32hex_table: [u8; 33] = *b"0123456789ABCDEFGHIJKLMNOPQRSTUV\0";

#[rustfmt::skip]
static b32hexlookup: [int8; 128] = [
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, -1, -1, -1, -1, -1, -1,
    -1, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24,
    25, 26, 27, 28, 29, 30, 31, -1, -1, -1, -1, -1, -1, -1, -1, -1,
    -1, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24,
    25, 26, 27, 28, 29, 30, 31, -1, -1, -1, -1, -1, -1, -1, -1, -1,
];

#[allow(unused_variables)]
unsafe extern "C" fn base32hex_enc_len(src: *const c_char, srclen: usize) -> uint64 {
    /* 5 bytes encode to 8 characters, round up to multiple of 8 for padding */
    ((srclen as uint64).wrapping_add(4) / 5).wrapping_mul(8)
}

#[allow(unused_variables)]
unsafe extern "C" fn base32hex_dec_len(src: *const c_char, srclen: usize) -> uint64 {
    /* Each 8 characters of input produces at most 5 bytes of output */
    (srclen as uint64).wrapping_mul(5) / 8
}

#[allow(clippy::manual_is_multiple_of)] /* the C's % */
unsafe extern "C" fn base32hex_encode(
    src: *const c_char,
    srclen: usize,
    dst: *mut c_char,
) -> uint64 {
    let data: *const c_uchar = src as *const c_uchar;
    let mut bits_buffer: uint32 = 0;
    let mut bits_in_buffer: c_int = 0;
    let mut output_pos: uint64 = 0;
    let mut i: usize;

    i = 0;
    while i < srclen {
        /* Add 8 bits to the buffer */
        bits_buffer = (bits_buffer << 8) | *data.add(i) as uint32;
        bits_in_buffer += 8;

        /* Extract 5-bit chunks while we have enough bits */
        while bits_in_buffer >= 5 {
            bits_in_buffer -= 5;
            /* Extract top 5 bits */
            *dst.add(output_pos as usize) =
                base32hex_table[((bits_buffer >> bits_in_buffer) & 0x1F) as usize] as c_char;
            output_pos += 1;
            /* Clear the extracted bits by masking */
            bits_buffer &= (1u32 << bits_in_buffer) - 1;
        }
        i += 1;
    }

    /* Handle remaining bits (if any) */
    if bits_in_buffer > 0 {
        *dst.add(output_pos as usize) =
            base32hex_table[((bits_buffer << (5 - bits_in_buffer)) & 0x1F) as usize] as c_char;
        output_pos += 1;
    }

    /* Add padding to make length a multiple of 8 (per RFC 4648) */
    while output_pos % 8 != 0 {
        *dst.add(output_pos as usize) = b'=' as c_char;
        output_pos += 1;
    }

    output_pos
}

unsafe extern "C" fn base32hex_decode(
    src: *const c_char,
    srclen: usize,
    dst: *mut c_char,
) -> uint64 {
    pg_func!(base32hex_decode);
    let srcend: *const c_char = src.add(srclen);
    let mut s: *const c_char = src;
    let mut bits_buffer: uint32 = 0;
    let mut bits_in_buffer: c_int = 0;
    let mut output_pos: uint64 = 0;
    let mut pos: c_int = 0; /* position within 8-character group (0-7) */
    let mut end: bool = false; /* have we seen padding? */

    while s < srcend {
        let c: c_char = *s;
        s = s.add(1);
        let mut val: c_int;

        /* Skip whitespace */
        if c == b' ' as c_char
            || c == b'\t' as c_char
            || c == b'\n' as c_char
            || c == b'\r' as c_char
        {
            continue;
        }

        if c == b'=' as c_char {
            /*
             * The first padding is only valid at positions 2, 4, 5, or 7
             * within an 8-character group (corresponding to 1, 2, 3, or 4
             * input bytes). We only check the position for the first '='
             * character.
             */
            if !end {
                if pos != 2 && pos != 4 && pos != 5 && pos != 7 {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                        errmsg!("unexpected \"=\" while decoding base32hex sequence")
                    );
                }
                end = true;
            }
            /* counts every '=', so it grows with the input */
            pos = pos.wrapping_add(1);
            continue;
        }

        /* No data characters allowed after padding */
        if end {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "invalid symbol \"%.*s\" found while decoding base32hex sequence",
                    pg_mblen_range(s.sub(1), srcend),
                    s.sub(1)
                )
            );
        }

        /* Decode base32hex character (0-9, A-V, case-insensitive) */
        val = -1;
        if (c as c_uchar) < 128 {
            val = b32hexlookup[c as c_uchar as usize] as c_int;
        }
        if val < 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "invalid symbol \"%.*s\" found while decoding base32hex sequence",
                    pg_mblen_range(s.sub(1), srcend),
                    s.sub(1)
                )
            );
        }

        /* Add 5 bits to buffer */
        /* val is converted to uint32 */
        bits_buffer = (bits_buffer << 5) | val as uint32;
        bits_in_buffer += 5;
        pos += 1;

        /* Extract 8-bit bytes when we have enough bits */
        while bits_in_buffer >= 8 {
            bits_in_buffer -= 8;
            *dst.add(output_pos as usize) = (bits_buffer >> bits_in_buffer) as c_uchar as c_char;
            output_pos += 1;
            /* Clear the extracted bits */
            bits_buffer &= (1u32 << bits_in_buffer) - 1;
        }

        /* Reset position after each complete 8-character group */
        if pos == 8 {
            pos = 0;
        }
    }

    output_pos
}

/*
 * Common
 */

/*
 * The C's element type is an anonymous struct; it is given a name here.  A
 * Rust static must be Sync, which a struct holding a raw pointer is not by
 * default; every name points to a string literal and nothing writes through
 * it.
 */
#[repr(C)]
struct enclist_entry {
    name: *const c_char,
    enc: pg_encoding,
}

unsafe impl Sync for enclist_entry {}

static enclist: [enclist_entry; 6] = [
    enclist_entry {
        name: c"hex".as_ptr(),
        enc: pg_encoding {
            encode_len: Some(hex_enc_len),
            decode_len: Some(hex_dec_len),
            encode: Some(hex_encode),
            decode: Some(hex_decode),
        },
    },
    enclist_entry {
        name: c"base64".as_ptr(),
        enc: pg_encoding {
            encode_len: Some(pg_base64_enc_len),
            decode_len: Some(pg_base64_dec_len),
            encode: Some(pg_base64_encode),
            decode: Some(pg_base64_decode),
        },
    },
    enclist_entry {
        name: c"base64url".as_ptr(),
        enc: pg_encoding {
            encode_len: Some(pg_base64url_enc_len),
            decode_len: Some(pg_base64url_dec_len),
            encode: Some(pg_base64url_encode),
            decode: Some(pg_base64url_decode),
        },
    },
    enclist_entry {
        name: c"base32hex".as_ptr(),
        enc: pg_encoding {
            encode_len: Some(base32hex_enc_len),
            decode_len: Some(base32hex_dec_len),
            encode: Some(base32hex_encode),
            decode: Some(base32hex_decode),
        },
    },
    enclist_entry {
        name: c"escape".as_ptr(),
        enc: pg_encoding {
            encode_len: Some(esc_enc_len),
            decode_len: Some(esc_dec_len),
            encode: Some(esc_encode),
            decode: Some(esc_decode),
        },
    },
    enclist_entry {
        name: core::ptr::null(),
        enc: pg_encoding {
            encode_len: None,
            decode_len: None,
            encode: None,
            decode: None,
        },
    },
];

unsafe fn pg_find_encoding(name: *const c_char) -> *const pg_encoding {
    let mut i: c_int;

    /* the loop stops at the terminating entry, so i stays in bounds */
    i = 0;
    while !enclist[i as usize].name.is_null() {
        if pg_strcasecmp(enclist[i as usize].name, name) == 0 {
            return &raw const enclist[i as usize].enc;
        }
        i += 1;
    }

    core::ptr::null()
}
