/*-------------------------------------------------------------------------
 *
 * md5_common.rs
 *	  Routines shared between all MD5 implementations used for encrypted
 *	  passwords.
 *
 * Sverre H. Huseby <sverrehu@online.no>
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/common/md5_common.rs
 *
 * Ported from md5_common.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{CStr, c_char, c_int, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, strcpy, strlen};
use pg_sys::*;

pg_check_decl!(pg_md5_hash(_, _, _, _));
pg_check_decl!(pg_md5_binary(_, _, _, _));
pg_check_decl!(pg_md5_encrypt(_, _, _, _, _));

/* MD5_DIGEST_LENGTH, an int in C, as an array length */
const MD5_DIGEST_LENGTH_: usize = MD5_DIGEST_LENGTH as usize;

unsafe fn bytesToHex(b: *mut uint8, s: *mut c_char) {
    static hex: &CStr = c"0123456789abcdef";
    let mut q: c_int;
    let mut w: c_int;

    q = 0;
    w = 0;
    while q < 16 {
        *s.offset(w as isize) = *hex
            .as_ptr()
            .offset(((*b.offset(q as isize) as c_int >> 4) & 0x0F) as isize);
        w += 1;
        *s.offset(w as isize) = *hex
            .as_ptr()
            .offset((*b.offset(q as isize) as c_int & 0x0F) as isize);
        w += 1;
        q += 1;
    }
    *s.offset(w as isize) = b'\0' as c_char;
}

/*
 *	pg_md5_hash
 *
 *	Calculates the MD5 sum of the bytes in a buffer.
 *
 *	SYNOPSIS	  #include "md5.h"
 *				  bool pg_md5_hash(const void *buff, size_t len, char *hexsum,
 *				                   const char **errstr)
 *
 *	INPUT		  buff	  the buffer containing the bytes that you want
 *						  the MD5 sum of.
 *				  len	  number of bytes in the buffer.
 *
 *	OUTPUT		  hexsum  the MD5 sum as a '\0'-terminated string of
 *						  hexadecimal digits.  an MD5 sum is 16 bytes long.
 *						  each byte is represented by two hexadecimal
 *						  characters.  you thus need to provide an array
 *						  of 33 characters, including the trailing '\0'.
 *
 *				  errstr  filled with a constant-string error message
 *						  on failure return; NULL on success.
 *
 *	RETURNS		  false on failure (out of memory for internal buffers
 *				  or MD5 computation failure) or true on success.
 *
 *	STANDARDS	  MD5 is described in RFC 1321.
 *
 *	AUTHOR		  Sverre H. Huseby <sverrehu@online.no>
 *
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_md5_hash(
    buff: *const c_void,
    len: usize,
    hexsum: *mut c_char,
    errstr: *mut *const c_char,
) -> bool {
    let mut sum: [uint8; MD5_DIGEST_LENGTH_] = [0; MD5_DIGEST_LENGTH_]; /* uninitialized in the C */
    let ctx: *mut pg_cryptohash_ctx;

    *errstr = core::ptr::null();
    ctx = pg_cryptohash_create(PG_MD5);
    if ctx.is_null() {
        *errstr = pg_cryptohash_error(null_mut()); /* returns OOM */
        return false;
    }

    if pg_cryptohash_init(ctx) < 0
        || pg_cryptohash_update(ctx, buff as *const uint8, len) < 0
        || pg_cryptohash_final(
            ctx,
            sum.as_mut_ptr(),
            size_of::<[uint8; MD5_DIGEST_LENGTH_]>(),
        ) < 0
    {
        *errstr = pg_cryptohash_error(ctx);
        pg_cryptohash_free(ctx);
        return false;
    }

    bytesToHex(sum.as_mut_ptr(), hexsum);
    pg_cryptohash_free(ctx);
    true
}

/*
 * pg_md5_binary
 *
 * As above, except that the MD5 digest is returned as a binary string
 * (of size MD5_DIGEST_LENGTH) rather than being converted to ASCII hex.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_md5_binary(
    buff: *const c_void,
    len: usize,
    outbuf: *mut uint8,
    errstr: *mut *const c_char,
) -> bool {
    let ctx: *mut pg_cryptohash_ctx;

    *errstr = core::ptr::null();
    ctx = pg_cryptohash_create(PG_MD5);
    if ctx.is_null() {
        *errstr = pg_cryptohash_error(null_mut()); /* returns OOM */
        return false;
    }

    if pg_cryptohash_init(ctx) < 0
        || pg_cryptohash_update(ctx, buff as *const uint8, len) < 0
        || pg_cryptohash_final(ctx, outbuf, MD5_DIGEST_LENGTH as usize) < 0
    {
        *errstr = pg_cryptohash_error(ctx);
        pg_cryptohash_free(ctx);
        return false;
    }

    pg_cryptohash_free(ctx);
    true
}

/*
 * Computes MD5 checksum of "passwd" (a null-terminated string) followed
 * by "salt" (which need not be null-terminated).
 *
 * Output format is "md5" followed by a 32-hex-digit MD5 checksum.
 * Hence, the output buffer "buf" must be at least 36 bytes long.
 *
 * Returns true if okay, false on error with *errstr providing some
 * error context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_md5_encrypt(
    passwd: *const c_char,
    salt: *const uint8,
    salt_len: usize,
    buf: *mut c_char,
    errstr: *mut *const c_char,
) -> bool {
    let passwd_len: usize = strlen(passwd);

    /* +1 here is just to avoid risk of unportable malloc(0) */
    let crypt_buf: *mut c_char =
        malloc(passwd_len.wrapping_add(salt_len).wrapping_add(1) as _) as *mut c_char;
    let ret: bool;

    if crypt_buf.is_null() {
        *errstr = gettext(c"out of memory".as_ptr());
        return false;
    }

    /*
     * Place salt at the end because it may be known by users trying to crack
     * the MD5 output.
     */
    memcpy(
        crypt_buf as *mut c_void,
        passwd as *const c_void,
        passwd_len,
    );
    memcpy(
        crypt_buf.add(passwd_len) as *mut c_void,
        salt as *const c_void,
        salt_len,
    );

    strcpy(buf, c"md5".as_ptr());
    ret = pg_md5_hash(
        crypt_buf as *const c_void,
        passwd_len.wrapping_add(salt_len),
        buf.add(3),
        errstr,
    );

    free(crypt_buf as *mut c_void);

    ret
}
