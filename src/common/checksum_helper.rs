/*-------------------------------------------------------------------------
 *
 * checksum_helper.rs
 *	  Compute a checksum of any of various types using common routines
 *
 * Portions Copyright (c) 2016-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *		  src/common/checksum_helper.rs
 *
 * Ported from checksum_helper.c.  The C file stays in the tree for the
 * frontend programs that compile it (port/DECISIONS.md, 3); the server
 * links this port.
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_char, c_int, c_void};
use core::mem::size_of;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(pg_checksum_parse_type(_, _));
pg_check_decl!(pg_checksum_type_name(_));
pg_check_decl!(pg_checksum_init(_, _));
pg_check_decl!(pg_checksum_update(_, _, _));
pg_check_decl!(pg_checksum_final(_, _));

/*
 * If 'name' is a recognized checksum type, set *type to the corresponding
 * constant and return true. Otherwise, set *type to CHECKSUM_TYPE_NONE and
 * return false.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_checksum_parse_type(
    name: *mut c_char,
    type_: *mut pg_checksum_type,
) -> bool {
    let mut result_type: pg_checksum_type = CHECKSUM_TYPE_NONE;
    let mut result: bool = true;

    if pg_strcasecmp(name, c"none".as_ptr()) == 0 {
        result_type = CHECKSUM_TYPE_NONE;
    } else if pg_strcasecmp(name, c"crc32c".as_ptr()) == 0 {
        result_type = CHECKSUM_TYPE_CRC32C;
    } else if pg_strcasecmp(name, c"sha224".as_ptr()) == 0 {
        result_type = CHECKSUM_TYPE_SHA224;
    } else if pg_strcasecmp(name, c"sha256".as_ptr()) == 0 {
        result_type = CHECKSUM_TYPE_SHA256;
    } else if pg_strcasecmp(name, c"sha384".as_ptr()) == 0 {
        result_type = CHECKSUM_TYPE_SHA384;
    } else if pg_strcasecmp(name, c"sha512".as_ptr()) == 0 {
        result_type = CHECKSUM_TYPE_SHA512;
    } else {
        result = false;
    }

    *type_ = result_type;
    result
}

/*
 * Get the canonical human-readable name corresponding to a checksum type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_checksum_type_name(type_: pg_checksum_type) -> *mut c_char {
    pg_func!(pg_checksum_type_name);
    match type_ {
        CHECKSUM_TYPE_NONE => return c"NONE".as_ptr().cast_mut(),
        CHECKSUM_TYPE_CRC32C => return c"CRC32C".as_ptr().cast_mut(),
        CHECKSUM_TYPE_SHA224 => return c"SHA224".as_ptr().cast_mut(),
        CHECKSUM_TYPE_SHA256 => return c"SHA256".as_ptr().cast_mut(),
        CHECKSUM_TYPE_SHA384 => return c"SHA384".as_ptr().cast_mut(),
        CHECKSUM_TYPE_SHA512 => return c"SHA512".as_ptr().cast_mut(),
        _ => {}
    }

    Assert!(false);
    c"???".as_ptr().cast_mut()
}

/*
 * Initialize a checksum context for checksums of the given type.
 * Returns 0 for a success, -1 for a failure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_checksum_init(
    context: *mut pg_checksum_context,
    type_: pg_checksum_type,
) -> c_int {
    (*context).type_ = type_;

    match type_ {
        CHECKSUM_TYPE_NONE => { /* do nothing */ }
        CHECKSUM_TYPE_CRC32C => {
            INIT_CRC32C(&raw mut (*context).raw_context.c_crc32c);
        }
        CHECKSUM_TYPE_SHA224 => {
            (*context).raw_context.c_sha2 = pg_cryptohash_create(PG_SHA224);
            if (*context).raw_context.c_sha2.is_null() {
                return -1;
            }
            if pg_cryptohash_init((*context).raw_context.c_sha2) < 0 {
                pg_cryptohash_free((*context).raw_context.c_sha2);
                return -1;
            }
        }
        CHECKSUM_TYPE_SHA256 => {
            (*context).raw_context.c_sha2 = pg_cryptohash_create(PG_SHA256);
            if (*context).raw_context.c_sha2.is_null() {
                return -1;
            }
            if pg_cryptohash_init((*context).raw_context.c_sha2) < 0 {
                pg_cryptohash_free((*context).raw_context.c_sha2);
                return -1;
            }
        }
        CHECKSUM_TYPE_SHA384 => {
            (*context).raw_context.c_sha2 = pg_cryptohash_create(PG_SHA384);
            if (*context).raw_context.c_sha2.is_null() {
                return -1;
            }
            if pg_cryptohash_init((*context).raw_context.c_sha2) < 0 {
                pg_cryptohash_free((*context).raw_context.c_sha2);
                return -1;
            }
        }
        CHECKSUM_TYPE_SHA512 => {
            (*context).raw_context.c_sha2 = pg_cryptohash_create(PG_SHA512);
            if (*context).raw_context.c_sha2.is_null() {
                return -1;
            }
            if pg_cryptohash_init((*context).raw_context.c_sha2) < 0 {
                pg_cryptohash_free((*context).raw_context.c_sha2);
                return -1;
            }
        }
        _ => {}
    }

    0
}

/*
 * Update a checksum context with new data.
 * Returns 0 for a success, -1 for a failure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_checksum_update(
    context: *mut pg_checksum_context,
    input: *const uint8,
    len: usize,
) -> c_int {
    match (*context).type_ {
        CHECKSUM_TYPE_NONE => { /* do nothing */ }
        CHECKSUM_TYPE_CRC32C => {
            COMP_CRC32C(&raw mut (*context).raw_context.c_crc32c, input, len);
        }
        CHECKSUM_TYPE_SHA224 | CHECKSUM_TYPE_SHA256 | CHECKSUM_TYPE_SHA384
        | CHECKSUM_TYPE_SHA512 => {
            if pg_cryptohash_update((*context).raw_context.c_sha2, input, len) < 0 {
                return -1;
            }
        }
        _ => {}
    }

    0
}

/*
 * Finalize a checksum computation and write the result to an output buffer.
 *
 * The caller must ensure that the buffer is at least PG_CHECKSUM_MAX_LENGTH
 * bytes in length. The return value is the number of bytes actually written,
 * or -1 for a failure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_checksum_final(
    context: *mut pg_checksum_context,
    output: *mut uint8,
) -> c_int {
    pg_func!(pg_checksum_final);
    let mut retval: c_int = 0;

    const _: () = assert!(
        size_of::<pg_crc32c>() <= PG_CHECKSUM_MAX_LENGTH as usize,
        "CRC-32C digest too big for PG_CHECKSUM_MAX_LENGTH"
    );
    const _: () = assert!(
        PG_SHA224_DIGEST_LENGTH <= PG_CHECKSUM_MAX_LENGTH,
        "SHA224 digest too big for PG_CHECKSUM_MAX_LENGTH"
    );
    const _: () = assert!(
        PG_SHA256_DIGEST_LENGTH <= PG_CHECKSUM_MAX_LENGTH,
        "SHA256 digest too big for PG_CHECKSUM_MAX_LENGTH"
    );
    const _: () = assert!(
        PG_SHA384_DIGEST_LENGTH <= PG_CHECKSUM_MAX_LENGTH,
        "SHA384 digest too big for PG_CHECKSUM_MAX_LENGTH"
    );
    const _: () = assert!(
        PG_SHA512_DIGEST_LENGTH <= PG_CHECKSUM_MAX_LENGTH,
        "SHA512 digest too big for PG_CHECKSUM_MAX_LENGTH"
    );

    match (*context).type_ {
        CHECKSUM_TYPE_NONE => {}
        CHECKSUM_TYPE_CRC32C => {
            FIN_CRC32C(&raw mut (*context).raw_context.c_crc32c);
            retval = size_of::<pg_crc32c>() as c_int;
            memcpy(
                output.cast::<c_void>(),
                (&raw const (*context).raw_context.c_crc32c).cast::<c_void>(),
                retval as usize,
            );
        }
        CHECKSUM_TYPE_SHA224 => {
            retval = PG_SHA224_DIGEST_LENGTH as c_int;
            if pg_cryptohash_final((*context).raw_context.c_sha2, output, retval as usize) < 0 {
                return -1;
            }
            pg_cryptohash_free((*context).raw_context.c_sha2);
        }
        CHECKSUM_TYPE_SHA256 => {
            retval = PG_SHA256_DIGEST_LENGTH as c_int;
            if pg_cryptohash_final((*context).raw_context.c_sha2, output, retval as usize) < 0 {
                return -1;
            }
            pg_cryptohash_free((*context).raw_context.c_sha2);
        }
        CHECKSUM_TYPE_SHA384 => {
            retval = PG_SHA384_DIGEST_LENGTH as c_int;
            if pg_cryptohash_final((*context).raw_context.c_sha2, output, retval as usize) < 0 {
                return -1;
            }
            pg_cryptohash_free((*context).raw_context.c_sha2);
        }
        CHECKSUM_TYPE_SHA512 => {
            retval = PG_SHA512_DIGEST_LENGTH as c_int;
            if pg_cryptohash_final((*context).raw_context.c_sha2, output, retval as usize) < 0 {
                return -1;
            }
            pg_cryptohash_free((*context).raw_context.c_sha2);
        }
        _ => {}
    }

    Assert!(retval <= PG_CHECKSUM_MAX_LENGTH as c_int);
    retval
}
