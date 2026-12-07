/*-------------------------------------------------------------------------
 * scram-common.rs
 *		Shared frontend/backend code for SCRAM authentication
 *
 * This contains the common low-level functions needed in both frontend and
 * backend, for implement the Salted Challenge Response Authentication
 * Mechanism (SCRAM), per IETF's RFC 5802.
 *
 * Portions Copyright (c) 2017-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/common/scram-common.rs
 *
 * Ported from scram-common.c.  The C file stays in the tree for the
 * frontend programs that compile it (port/DECISIONS.md, 3); the server
 * links this port.
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_char, c_int, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, strlen};
use pg_sys::*;

pg_check_decl!(scram_SaltedPassword(_, _, _, _, _, _, _, _));
pg_check_decl!(scram_H(_, _, _, _, _));
pg_check_decl!(scram_ClientKey(_, _, _, _, _));
pg_check_decl!(scram_ServerKey(_, _, _, _, _));
pg_check_decl!(scram_build_secret(_, _, _, _, _, _, _));

/*
 * Calculate SaltedPassword.
 *
 * The password should already be normalized by SASLprep.  Returns 0 on
 * success, -1 on failure with *errstr pointing to a message about the
 * error details.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn scram_SaltedPassword(
    password: *const c_char,
    hash_type: pg_cryptohash_type,
    key_length: c_int,
    salt: *const uint8,
    saltlen: c_int,
    iterations: c_int,
    result: *mut uint8,
    errstr: *mut *const c_char,
) -> c_int {
    let password_len: c_int = strlen(password) as c_int;
    let one: uint32 = pg_hton32(1);
    let mut i: c_int;
    let mut j: c_int;
    let mut Ui: [uint8; SCRAM_MAX_KEY_LEN as usize] = [0; SCRAM_MAX_KEY_LEN as usize]; /* uninitialized in the C */
    let mut Ui_prev: [uint8; SCRAM_MAX_KEY_LEN as usize] = [0; SCRAM_MAX_KEY_LEN as usize]; /* uninitialized in the C */
    let hmac_ctx: *mut pg_hmac_ctx = pg_hmac_create(hash_type);

    if hmac_ctx.is_null() {
        *errstr = pg_hmac_error(null_mut()); /* returns OOM */
        return -1;
    }

    /*
     * Iterate hash calculation of HMAC entry using given salt.  This is
     * essentially PBKDF2 (see RFC2898) with HMAC() as the pseudorandom
     * function.
     */

    /* First iteration */
    if pg_hmac_init(hmac_ctx, password as *const uint8, password_len as usize) < 0
        || pg_hmac_update(hmac_ctx, salt, saltlen as usize) < 0
        || pg_hmac_update(
            hmac_ctx,
            (&raw const one) as *const uint8,
            size_of::<uint32>(),
        ) < 0
        || pg_hmac_final(hmac_ctx, Ui_prev.as_mut_ptr(), key_length as usize) < 0
    {
        *errstr = pg_hmac_error(hmac_ctx);
        pg_hmac_free(hmac_ctx);
        return -1;
    }

    memcpy(
        result as *mut c_void,
        Ui_prev.as_ptr() as *const c_void,
        key_length as usize,
    );

    /* Subsequent iterations */
    i = 1;
    while i < iterations {
        /*
         * Make sure that this is interruptible as scram_iterations could be
         * set to a large value.
         */
        CHECK_FOR_INTERRUPTS();

        if pg_hmac_init(hmac_ctx, password as *const uint8, password_len as usize) < 0
            || pg_hmac_update(hmac_ctx, Ui_prev.as_ptr(), key_length as usize) < 0
            || pg_hmac_final(hmac_ctx, Ui.as_mut_ptr(), key_length as usize) < 0
        {
            *errstr = pg_hmac_error(hmac_ctx);
            pg_hmac_free(hmac_ctx);
            return -1;
        }

        j = 0;
        while j < key_length {
            /* result[j] ^= Ui[j]; */
            *result.offset(j as isize) ^= *Ui.as_ptr().offset(j as isize);
            j += 1;
        }
        memcpy(
            Ui_prev.as_mut_ptr() as *mut c_void,
            Ui.as_ptr() as *const c_void,
            key_length as usize,
        );
        i += 1;
    }

    pg_hmac_free(hmac_ctx);
    0
}

/*
 * Calculate hash for a NULL-terminated string. (The NULL terminator is
 * not included in the hash).  Returns 0 on success, -1 on failure with *errstr
 * pointing to a message about the error details.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn scram_H(
    input: *const uint8,
    hash_type: pg_cryptohash_type,
    key_length: c_int,
    result: *mut uint8,
    errstr: *mut *const c_char,
) -> c_int {
    let ctx: *mut pg_cryptohash_ctx;

    ctx = pg_cryptohash_create(hash_type);
    if ctx.is_null() {
        *errstr = pg_cryptohash_error(null_mut()); /* returns OOM */
        return -1;
    }

    if pg_cryptohash_init(ctx) < 0
        || pg_cryptohash_update(ctx, input, key_length as usize) < 0
        || pg_cryptohash_final(ctx, result, key_length as usize) < 0
    {
        *errstr = pg_cryptohash_error(ctx);
        pg_cryptohash_free(ctx);
        return -1;
    }

    pg_cryptohash_free(ctx);
    0
}

/*
 * Calculate ClientKey.  Returns 0 on success, -1 on failure with *errstr
 * pointing to a message about the error details.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn scram_ClientKey(
    salted_password: *const uint8,
    hash_type: pg_cryptohash_type,
    key_length: c_int,
    result: *mut uint8,
    errstr: *mut *const c_char,
) -> c_int {
    let ctx: *mut pg_hmac_ctx = pg_hmac_create(hash_type);

    if ctx.is_null() {
        *errstr = pg_hmac_error(null_mut()); /* returns OOM */
        return -1;
    }

    if pg_hmac_init(ctx, salted_password, key_length as usize) < 0
        || pg_hmac_update(
            ctx,
            c"Client Key".as_ptr() as *const uint8,
            strlen(c"Client Key".as_ptr()),
        ) < 0
        || pg_hmac_final(ctx, result, key_length as usize) < 0
    {
        *errstr = pg_hmac_error(ctx);
        pg_hmac_free(ctx);
        return -1;
    }

    pg_hmac_free(ctx);
    0
}

/*
 * Calculate ServerKey.  Returns 0 on success, -1 on failure with *errstr
 * pointing to a message about the error details.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn scram_ServerKey(
    salted_password: *const uint8,
    hash_type: pg_cryptohash_type,
    key_length: c_int,
    result: *mut uint8,
    errstr: *mut *const c_char,
) -> c_int {
    let ctx: *mut pg_hmac_ctx = pg_hmac_create(hash_type);

    if ctx.is_null() {
        *errstr = pg_hmac_error(null_mut()); /* returns OOM */
        return -1;
    }

    if pg_hmac_init(ctx, salted_password, key_length as usize) < 0
        || pg_hmac_update(
            ctx,
            c"Server Key".as_ptr() as *const uint8,
            strlen(c"Server Key".as_ptr()),
        ) < 0
        || pg_hmac_final(ctx, result, key_length as usize) < 0
    {
        *errstr = pg_hmac_error(ctx);
        pg_hmac_free(ctx);
        return -1;
    }

    pg_hmac_free(ctx);
    0
}

/*
 * Construct a SCRAM secret, for storing in pg_authid.rolpassword.
 *
 * The password should already have been processed with SASLprep, if necessary!
 *
 * The result is palloc'd or malloc'd, so caller is responsible for freeing it.
 *
 * On error, returns NULL and sets *errstr to point to a message about the
 * error details.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn scram_build_secret(
    hash_type: pg_cryptohash_type,
    key_length: c_int,
    salt: *const uint8,
    saltlen: c_int,
    iterations: c_int,
    password: *const c_char,
    errstr: *mut *const c_char,
) -> *mut c_char {
    pg_func!(scram_build_secret);
    let mut salted_password: [uint8; SCRAM_MAX_KEY_LEN as usize] = [0; SCRAM_MAX_KEY_LEN as usize]; /* uninitialized in the C */
    let mut stored_key: [uint8; SCRAM_MAX_KEY_LEN as usize] = [0; SCRAM_MAX_KEY_LEN as usize]; /* uninitialized in the C */
    let mut server_key: [uint8; SCRAM_MAX_KEY_LEN as usize] = [0; SCRAM_MAX_KEY_LEN as usize]; /* uninitialized in the C */
    let result: *mut c_char;
    let mut p: *mut c_char;
    let maxlen: c_int;
    let encoded_salt_len: c_int;
    let encoded_stored_len: c_int;
    let encoded_server_len: c_int;
    let mut encoded_result: c_int;

    /* Only this hash method is supported currently */
    Assert!(hash_type == PG_SHA256);

    Assert!(iterations > 0);

    /* Calculate StoredKey and ServerKey */
    if scram_SaltedPassword(
        password,
        hash_type,
        key_length,
        salt,
        saltlen,
        iterations,
        salted_password.as_mut_ptr(),
        errstr,
    ) < 0
        || scram_ClientKey(
            salted_password.as_ptr(),
            hash_type,
            key_length,
            stored_key.as_mut_ptr(),
            errstr,
        ) < 0
        || scram_H(
            stored_key.as_ptr(),
            hash_type,
            key_length,
            stored_key.as_mut_ptr(),
            errstr,
        ) < 0
        || scram_ServerKey(
            salted_password.as_ptr(),
            hash_type,
            key_length,
            server_key.as_mut_ptr(),
            errstr,
        ) < 0
    {
        /* errstr is filled already here */
        // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
        elog!(
            ERROR,
            "could not calculate stored key and server key: %s",
            *errstr
        );
    }

    /*----------
     * The format is:
     * SCRAM-SHA-256$<iteration count>:<salt>$<StoredKey>:<ServerKey>
     *----------
     */
    encoded_salt_len = pg_b64_enc_len(saltlen);
    encoded_stored_len = pg_b64_enc_len(key_length);
    encoded_server_len = pg_b64_enc_len(key_length);

    /* computed in size_t, as strlen() gives it, and stored in an int */
    maxlen = strlen(c"SCRAM-SHA-256".as_ptr())
        .wrapping_add(1)
        .wrapping_add(10)
        .wrapping_add(1) /* iteration count */
        .wrapping_add(encoded_salt_len as usize)
        .wrapping_add(1) /* Base64-encoded salt */
        .wrapping_add(encoded_stored_len as usize)
        .wrapping_add(1) /* Base64-encoded StoredKey */
        .wrapping_add(encoded_server_len as usize)
        .wrapping_add(1) as c_int; /* Base64-encoded ServerKey */

    // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
    result = palloc(maxlen as Size) as *mut c_char;

    p = result.offset(sprintf!(result, "SCRAM-SHA-256$%d:", iterations) as isize);

    /* salt */
    encoded_result = pg_b64_encode(salt, saltlen, p, encoded_salt_len);
    if encoded_result < 0 {
        *errstr = gettext(c"could not encode salt".as_ptr());
        // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
        elog!(ERROR, "%s", *errstr);
    }
    p = p.offset(encoded_result as isize);
    *p = b'$' as c_char;
    p = p.offset(1);

    /* stored key */
    encoded_result = pg_b64_encode(stored_key.as_ptr(), key_length, p, encoded_stored_len);
    if encoded_result < 0 {
        *errstr = gettext(c"could not encode stored key".as_ptr());
        // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
        elog!(ERROR, "%s", *errstr);
    }

    p = p.offset(encoded_result as isize);
    *p = b':' as c_char;
    p = p.offset(1);

    /* server key */
    encoded_result = pg_b64_encode(server_key.as_ptr(), key_length, p, encoded_server_len);
    if encoded_result < 0 {
        *errstr = gettext(c"could not encode server key".as_ptr());
        // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
        elog!(ERROR, "%s", *errstr);
    }

    p = p.offset(encoded_result as isize);
    *p = b'\0' as c_char;
    p = p.offset(1);

    Assert!(p.offset_from(result) <= maxlen as isize);

    result
}
