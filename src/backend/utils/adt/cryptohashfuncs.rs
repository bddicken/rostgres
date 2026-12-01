/*-------------------------------------------------------------------------
 *
 * cryptohashfuncs.rs
 *	  Cryptographic hash functions
 *
 * Portions Copyright (c) 2018-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/cryptohashfuncs.rs
 *
 * Ported from cryptohashfuncs.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_void};
use core::ptr::null;

use pg_sys::*;

pg_check_decl!(md5_text(_));
pg_check_decl!(md5_bytea(_));
pg_check_decl!(sha224_bytea(_));
pg_check_decl!(sha256_bytea(_));
pg_check_decl!(sha384_bytea(_));
pg_check_decl!(sha512_bytea(_));

/*
 * MD5
 */

/* MD5 produces a 16 byte (128 bit) hash; double it for hex */
const MD5_HASH_LEN: c_int = 32;

/*
 * Create an MD5 hash of a text value and return it as hex string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn md5_text(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(md5_text);
    let in_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let len: usize;
    let mut hexsum: [c_char; (MD5_HASH_LEN + 1) as usize] = [0; (MD5_HASH_LEN + 1) as usize];
    let mut errstr: *const c_char = null();

    /* Calculate the length of the buffer using varlena metadata */
    len = VARSIZE_ANY_EXHDR(in_text);

    /* get the hash result */
    if pg_md5_hash(
        VARDATA_ANY(in_text) as *const c_void,
        len,
        hexsum.as_mut_ptr(),
        &raw mut errstr,
    ) == false
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INTERNAL_ERROR),
            errmsg!("could not compute %s hash: %s", c"MD5", errstr)
        );
    }

    /* convert to text and return it */
    PointerGetDatum(cstring_to_text(hexsum.as_ptr()))
}

/*
 * Create an MD5 hash of a bytea value and return it as a hex string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn md5_bytea(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(md5_bytea);
    let in_: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let len: usize;
    let mut hexsum: [c_char; (MD5_HASH_LEN + 1) as usize] = [0; (MD5_HASH_LEN + 1) as usize];
    let mut errstr: *const c_char = null();

    len = VARSIZE_ANY_EXHDR(in_);
    if pg_md5_hash(
        VARDATA_ANY(in_) as *const c_void,
        len,
        hexsum.as_mut_ptr(),
        &raw mut errstr,
    ) == false
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INTERNAL_ERROR),
            errmsg!("could not compute %s hash: %s", c"MD5", errstr)
        );
    }

    PointerGetDatum(cstring_to_text(hexsum.as_ptr()))
}

/*
 * Internal routine to compute a cryptohash with the given bytea input.
 */
#[inline]
unsafe fn cryptohash_internal(type_: pg_cryptohash_type, input: *mut bytea) -> *mut bytea {
    pg_func!(cryptohash_internal);
    let data: *const uint8;
    let mut typestr: *const c_char = null();
    let mut digest_len: c_int = 0;
    let len: usize;
    let ctx: *mut pg_cryptohash_ctx;
    let result: *mut bytea;

    /*
     * The C switch has a case for every member of the enum and no default,
     * so any other value falls out of it with nothing done.
     */
    match type_ {
        PG_SHA224 => {
            typestr = c"SHA224".as_ptr();
            digest_len = PG_SHA224_DIGEST_LENGTH;
        }
        PG_SHA256 => {
            typestr = c"SHA256".as_ptr();
            digest_len = PG_SHA256_DIGEST_LENGTH;
        }
        PG_SHA384 => {
            typestr = c"SHA384".as_ptr();
            digest_len = PG_SHA384_DIGEST_LENGTH;
        }
        PG_SHA512 => {
            typestr = c"SHA512".as_ptr();
            digest_len = PG_SHA512_DIGEST_LENGTH;
        }
        PG_MD5 | PG_SHA1 => {
            elog!(ERROR, "unsupported cryptohash type %d", type_ as c_int);
        }
        _ => {}
    }

    result = palloc0((digest_len + VARHDRSZ) as Size) as *mut bytea;
    len = VARSIZE_ANY_EXHDR(input);
    data = VARDATA_ANY(input) as *mut c_uchar;

    ctx = pg_cryptohash_create(type_);
    if pg_cryptohash_init(ctx) < 0 {
        elog!(
            ERROR,
            "could not initialize %s context: %s",
            typestr,
            pg_cryptohash_error(ctx)
        );
    }
    if pg_cryptohash_update(ctx, data, len) < 0 {
        elog!(
            ERROR,
            "could not update %s context: %s",
            typestr,
            pg_cryptohash_error(ctx)
        );
    }
    if pg_cryptohash_final(ctx, VARDATA(result) as *mut c_uchar, digest_len as usize) < 0 {
        elog!(
            ERROR,
            "could not finalize %s context: %s",
            typestr,
            pg_cryptohash_error(ctx)
        );
    }
    pg_cryptohash_free(ctx);

    SET_VARSIZE(result, (digest_len + VARHDRSZ) as Size);

    result
}

/*
 * SHA-2 variants
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sha224_bytea(fcinfo: FunctionCallInfo) -> Datum {
    let result: *mut bytea = cryptohash_internal(PG_SHA224, PG_GETARG_BYTEA_PP(fcinfo, 0));

    PointerGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sha256_bytea(fcinfo: FunctionCallInfo) -> Datum {
    let result: *mut bytea = cryptohash_internal(PG_SHA256, PG_GETARG_BYTEA_PP(fcinfo, 0));

    PointerGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sha384_bytea(fcinfo: FunctionCallInfo) -> Datum {
    let result: *mut bytea = cryptohash_internal(PG_SHA384, PG_GETARG_BYTEA_PP(fcinfo, 0));

    PointerGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sha512_bytea(fcinfo: FunctionCallInfo) -> Datum {
    let result: *mut bytea = cryptohash_internal(PG_SHA512, PG_GETARG_BYTEA_PP(fcinfo, 0));

    PointerGetDatum(result)
}
