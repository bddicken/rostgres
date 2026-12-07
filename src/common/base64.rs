/*-------------------------------------------------------------------------
 *
 * base64.rs
 *	  Encoding and decoding routines for base64 without whitespace.
 *
 * Copyright (c) 2001-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/common/base64.rs
 *
 * Ported from base64.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_char, c_int, c_uchar, c_void};

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(pg_b64_encode(_, _, _, _));
pg_check_decl!(pg_b64_decode(_, _, _, _));
pg_check_decl!(pg_b64_enc_len(_));
pg_check_decl!(pg_b64_dec_len(_));

/*
 * BASE64
 */

/* the C's char array of the string literal, with its terminating NUL */
static _base64: [u8; 65] = *b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/\0";

static b64lookup: [int8; 128] = [
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, //
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, //
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, 62, -1, -1, -1, 63, //
    52, 53, 54, 55, 56, 57, 58, 59, 60, 61, -1, -1, -1, -1, -1, -1, //
    -1, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, //
    15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, -1, -1, -1, -1, -1, //
    -1, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, //
    41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, -1, -1, -1, -1, -1, //
];

/*
 * pg_b64_encode
 *
 * Encode the 'src' byte array into base64.  Returns the length of the encoded
 * string, and -1 in the event of an error with the result buffer zeroed for
 * safety.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_b64_encode(
    src: *const uint8,
    len: c_int,
    dst: *mut c_char,
    dstlen: c_int,
) -> c_int {
    let mut p: *mut c_char;
    let mut s: *const uint8;
    let end: *const uint8 = src.offset(len as isize);
    let mut pos: c_int = 2;
    let mut buf: uint32 = 0;

    s = src;
    p = dst;

    'error: {
        while s < end {
            buf |= ((*s as c_int) << (pos << 3)) as uint32;
            pos -= 1;
            s = s.add(1);

            /* write it out */
            if pos < 0 {
                /*
                 * Leave if there is an overflow in the area allocated for the
                 * encoded string.
                 */
                if (p.offset_from(dst) + 4) > dstlen as isize {
                    break 'error;
                }

                *p = _base64[((buf >> 18) & 0x3f) as usize] as c_char;
                p = p.add(1);
                *p = _base64[((buf >> 12) & 0x3f) as usize] as c_char;
                p = p.add(1);
                *p = _base64[((buf >> 6) & 0x3f) as usize] as c_char;
                p = p.add(1);
                *p = _base64[(buf & 0x3f) as usize] as c_char;
                p = p.add(1);

                pos = 2;
                buf = 0;
            }
        }
        if pos != 2 {
            /*
             * Leave if there is an overflow in the area allocated for the encoded
             * string.
             */
            if (p.offset_from(dst) + 4) > dstlen as isize {
                break 'error;
            }

            *p = _base64[((buf >> 18) & 0x3f) as usize] as c_char;
            p = p.add(1);
            *p = _base64[((buf >> 12) & 0x3f) as usize] as c_char;
            p = p.add(1);
            *p = if pos == 0 {
                _base64[((buf >> 6) & 0x3f) as usize] as c_char
            } else {
                b'=' as c_char
            };
            p = p.add(1);
            *p = b'=' as c_char;
            p = p.add(1);
        }

        Assert!(p.offset_from(dst) <= dstlen as isize);
        return p.offset_from(dst) as c_int;
    }

    /* error: */
    memset(dst as *mut c_void, 0, dstlen as usize);
    -1
}

/*
 * pg_b64_decode
 *
 * Decode the given base64 string.  Returns the length of the decoded
 * string on success, and -1 in the event of an error with the result
 * buffer zeroed for safety.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_b64_decode(
    src: *const c_char,
    len: c_int,
    dst: *mut uint8,
    dstlen: c_int,
) -> c_int {
    let srcend: *const c_char = src.offset(len as isize);
    let mut s: *const c_char = src;
    let mut p: *mut uint8 = dst;
    let mut c: c_char;
    #[allow(unused_assignments)] /* the C's initializer, which nothing reads */ let mut b: c_int =
        0;
    let mut buf: uint32 = 0;
    let mut pos: c_int = 0;
    let mut end: c_int = 0;

    'error: {
        while s < srcend {
            c = *s;
            s = s.add(1);

            /* Leave if a whitespace is found */
            if c == b' ' as c_char
                || c == b'\t' as c_char
                || c == b'\n' as c_char
                || c == b'\r' as c_char
            {
                break 'error;
            }

            if c == b'=' as c_char {
                /* end sequence */
                if end == 0 {
                    if pos == 2 {
                        end = 1;
                    } else if pos == 3 {
                        end = 2;
                    } else {
                        /*
                         * Unexpected "=" character found while decoding base64
                         * sequence.
                         */
                        break 'error;
                    }
                }
                b = 0;
            } else {
                b = -1;
                if (c as c_int) > 0 && (c as c_int) < 127 {
                    b = b64lookup[c as c_uchar as usize] as c_int;
                }
                if b < 0 {
                    /* invalid symbol found */
                    break 'error;
                }
            }
            /* add it to buffer */
            buf = (buf << 6).wrapping_add(b as uint32);
            pos += 1;
            if pos == 4 {
                /*
                 * Leave if there is an overflow in the area allocated for the
                 * decoded string.
                 */
                if (p.offset_from(dst) + 1) > dstlen as isize {
                    break 'error;
                }
                *p = ((buf >> 16) & 255) as uint8;
                p = p.add(1);

                if end == 0 || end > 1 {
                    /* overflow check */
                    if (p.offset_from(dst) + 1) > dstlen as isize {
                        break 'error;
                    }
                    *p = ((buf >> 8) & 255) as uint8;
                    p = p.add(1);
                }
                if end == 0 || end > 2 {
                    /* overflow check */
                    if (p.offset_from(dst) + 1) > dstlen as isize {
                        break 'error;
                    }
                    *p = (buf & 255) as uint8;
                    p = p.add(1);
                }
                buf = 0;
                pos = 0;
            }
        }

        if pos != 0 {
            /*
             * base64 end sequence is invalid.  Input data is missing padding, is
             * truncated or is otherwise corrupted.
             */
            break 'error;
        }

        Assert!(p.offset_from(dst) <= dstlen as isize);
        return p.offset_from(dst) as c_int;
    }

    /* error: */
    memset(dst as *mut c_void, 0, dstlen as usize);
    -1
}

/*
 * pg_b64_enc_len
 *
 * Returns to caller the length of the string if it were encoded with
 * base64 based on the length provided by caller.  This is useful to
 * estimate how large a buffer allocation needs to be done before doing
 * the actual encoding.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_b64_enc_len(srclen: c_int) -> c_int {
    /* 3 bytes will be converted to 4 */
    (srclen.wrapping_add(2) / 3).wrapping_mul(4)
}

/*
 * pg_b64_dec_len
 *
 * Returns to caller the length of the string if it were to be decoded
 * with base64, based on the length given by caller.  This is useful to
 * estimate how large a buffer allocation needs to be done before doing
 * the actual decoding.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_b64_dec_len(srclen: c_int) -> c_int {
    srclen.wrapping_mul(3) >> 2
}
