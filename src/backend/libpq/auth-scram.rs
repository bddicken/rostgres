/*-------------------------------------------------------------------------
 *
 * auth-scram.rs
 *	  Server-side implementation of the SASL SCRAM-SHA-256 mechanism.
 *
 * See the following RFCs for more details:
 * - RFC 5802: https://tools.ietf.org/html/rfc5802
 * - RFC 5803: https://tools.ietf.org/html/rfc5803
 * - RFC 7677: https://tools.ietf.org/html/rfc7677
 *
 * Here are some differences:
 *
 * - Username from the authentication exchange is not used. The client
 *	 should send an empty string as the username.
 *
 * - If the password isn't valid UTF-8, or contains characters prohibited
 *	 by the SASLprep profile, we skip the SASLprep pre-processing and use
 *	 the raw bytes in calculating the hash.
 *
 * - If channel binding is used, the channel binding type is always
 *	 "tls-server-end-point".  The spec says the default is "tls-unique"
 *	 (RFC 5802, section 6.1. Default Channel Binding), but there are some
 *	 problems with that.  Firstly, not all SSL libraries provide an API to
 *	 get the TLS Finished message, required to use "tls-unique".  Secondly,
 *	 "tls-unique" is not specified for TLS v1.3, and as of this writing,
 *	 it's not clear if there will be a replacement.  We could support both
 *	 "tls-server-end-point" and "tls-unique", but for our use case,
 *	 "tls-unique" doesn't really have any advantages.  The main advantage
 *	 of "tls-unique" would be that it works even if the server doesn't
 *	 have a certificate, but PostgreSQL requires a server certificate
 *	 whenever SSL is used, anyway.
 *
 *
 * The password stored in pg_authid consists of the iteration count, salt,
 * StoredKey and ServerKey.
 *
 * SASLprep usage
 * --------------
 *
 * One notable difference to the SCRAM specification is that while the
 * specification dictates that the password is in UTF-8, and prohibits
 * certain characters, we are more lenient.  If the password isn't a valid
 * UTF-8 string, or contains prohibited characters, the raw bytes are used
 * to calculate the hash instead, without SASLprep processing.  This is
 * because PostgreSQL supports other encodings too, and the encoding being
 * used during authentication is undefined (client_encoding isn't set until
 * after authentication).  In effect, we try to interpret the password as
 * UTF-8 and apply SASLprep processing, but if it looks invalid, we assume
 * that it's in some other encoding.
 *
 * In the worst case, we misinterpret a password that's in a different
 * encoding as being Unicode, because it happens to consists entirely of
 * valid UTF-8 bytes, and we apply Unicode normalization to it.  As long
 * as we do that consistently, that will not lead to failed logins.
 * Fortunately, the UTF-8 byte sequences that are ignored by SASLprep
 * don't correspond to any commonly used characters in any of the other
 * supported encodings, so it should not lead to any significant loss in
 * entropy, even if the normalization is incorrectly applied to a
 * non-UTF-8 password.
 *
 * Error handling
 * --------------
 *
 * Don't reveal user information to an unauthenticated client.  We don't
 * want an attacker to be able to probe whether a particular username is
 * valid.  In SCRAM, the server has to read the salt and iteration count
 * from the user's stored secret, and send it to the client.  To avoid
 * revealing whether a user exists, when the client tries to authenticate
 * with a username that doesn't exist, or doesn't have a valid SCRAM
 * secret in pg_authid, we create a fake salt and iteration count
 * on-the-fly, and proceed with the authentication with that.  In the end,
 * we'll reject the attempt, as if an incorrect password was given.  When
 * we are performing a "mock" authentication, the 'doomed' flag in
 * scram_state is set.
 *
 * In the error messages, avoid printing strings from the client, unless
 * you check that they are pure ASCII.  We don't want an unauthenticated
 * attacker to be able to spam the logs with characters that are not valid
 * to the encoding being used, whatever that is.  We cannot avoid that in
 * general, after logging in, but let's do what we can here.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/libpq/auth-scram.rs
 *
 * Ported from auth-scram.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_uint, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::{null, null_mut};

use pg_sys::libc::{errno, memcpy, memset, strcmp, strlen, strsep, strtol};
use pg_sys::*;

pg_check_decl!(pg_be_scram_build_secret(_));
pg_check_decl!(scram_verify_plain_password(_, _, _));
pg_check_decl!(parse_scram_secret(_, _, _, _, _, _, _));

/*
 * static void scram_get_mechanisms(Port *port, StringInfo buf);
 * static void *scram_init(Port *port, const char *selected_mech,
 *						const char *shadow_pass);
 * static int	scram_exchange(void *opaq, const char *input, int inputlen,
 *						   char **output, int *outputlen,
 *						   const char **logdetail);
 *
 * Forward declarations, which Rust does not need.
 */

/* Mechanism declaration */
#[unsafe(no_mangle)]
pub static pg_be_scram_mech: pg_be_sasl_mech = pg_be_sasl_mech {
    get_mechanisms: Some(scram_get_mechanisms),
    init: Some(scram_init),
    exchange: Some(scram_exchange),

    max_message_length: PG_MAX_SASL_MESSAGE_LENGTH,
};

/* pg_be_scram_mech has the type libpq/scram.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const pg_be_sasl_mech; 2] = [
            &raw const pg_sys::pg_be_scram_mech,
            &raw const pg_be_scram_mech,
        ];
    }
};

/*
 * Status data for a SCRAM authentication exchange.  This should be kept
 * internal to this file.
 */
type scram_state_enum = c_uint;
const SCRAM_AUTH_INIT: scram_state_enum = 0;
const SCRAM_AUTH_SALT_SENT: scram_state_enum = 1;
const SCRAM_AUTH_FINISHED: scram_state_enum = 2;

#[repr(C)]
struct scram_state {
    state: scram_state_enum,

    port: *mut Port,
    channel_binding_in_use: bool,

    /* State data depending on the hash type */
    hash_type: pg_cryptohash_type,
    key_length: c_int,

    iterations: c_int,
    salt: *mut c_char, /* base64-encoded */
    ClientKey: [uint8; SCRAM_MAX_KEY_LEN as usize],
    StoredKey: [uint8; SCRAM_MAX_KEY_LEN as usize],
    ServerKey: [uint8; SCRAM_MAX_KEY_LEN as usize],

    /* Fields of the first message from client */
    cbind_flag: c_char,
    client_first_message_bare: *mut c_char,
    client_username: *mut c_char,
    client_nonce: *mut c_char,

    /* Fields from the last message from client */
    client_final_message_without_proof: *mut c_char,
    client_final_nonce: *mut c_char,
    ClientProof: [uint8; SCRAM_MAX_KEY_LEN as usize],

    /* Fields generated in the server */
    server_first_message: *mut c_char,
    server_nonce: *mut c_char,

    /*
     * If something goes wrong during the authentication, or we are performing
     * a "mock" authentication (see comments at top of file), the 'doomed'
     * flag is set.  A reason for the failure, for the server log, is put in
     * 'logdetail'.
     */
    doomed: bool,
    logdetail: *mut c_char,
}

/* the layout of the C's struct, from sizeof and offsetof on arm64 and x86-64 */
const _: () = {
    assert!(size_of::<scram_state>() == 248);
    assert!(offset_of!(scram_state, state) == 0);
    assert!(offset_of!(scram_state, port) == 8);
    assert!(offset_of!(scram_state, channel_binding_in_use) == 16);
    assert!(offset_of!(scram_state, hash_type) == 20);
    assert!(offset_of!(scram_state, key_length) == 24);
    assert!(offset_of!(scram_state, iterations) == 28);
    assert!(offset_of!(scram_state, salt) == 32);
    assert!(offset_of!(scram_state, ClientKey) == 40);
    assert!(offset_of!(scram_state, StoredKey) == 72);
    assert!(offset_of!(scram_state, ServerKey) == 104);
    assert!(offset_of!(scram_state, cbind_flag) == 136);
    assert!(offset_of!(scram_state, client_first_message_bare) == 144);
    assert!(offset_of!(scram_state, client_username) == 152);
    assert!(offset_of!(scram_state, client_nonce) == 160);
    assert!(offset_of!(scram_state, client_final_message_without_proof) == 168);
    assert!(offset_of!(scram_state, client_final_nonce) == 176);
    assert!(offset_of!(scram_state, ClientProof) == 184);
    assert!(offset_of!(scram_state, server_first_message) == 216);
    assert!(offset_of!(scram_state, server_nonce) == 224);
    assert!(offset_of!(scram_state, doomed) == 232);
    assert!(offset_of!(scram_state, logdetail) == 240);
};

/*
 * static void read_client_first_message(scram_state *state, const char *input);
 * static void read_client_final_message(scram_state *state, const char *input);
 * static char *build_server_first_message(scram_state *state);
 * static char *build_server_final_message(scram_state *state);
 * static bool verify_client_proof(scram_state *state);
 * static bool verify_final_nonce(scram_state *state);
 * static void mock_scram_secret(const char *username, pg_cryptohash_type *hash_type,
 *							  int *iterations, int *key_length, char **salt,
 *							  uint8 *stored_key, uint8 *server_key);
 * static bool is_scram_printable(char *p);
 * static char *sanitize_char(char c);
 * static char *sanitize_str(const char *s);
 * static uint8 *scram_mock_salt(const char *username,
 *							  pg_cryptohash_type hash_type,
 *							  int key_length);
 *
 * Forward declarations, which Rust does not need.
 */

/*
 * The number of iterations to use when generating new secrets.
 */
#[unsafe(no_mangle)]
pub static mut scram_sha_256_iterations: c_int = SCRAM_SHA_256_DEFAULT_ITERATIONS;

/* scram_sha_256_iterations has the type libpq/scram.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::scram_sha_256_iterations,
            &raw mut scram_sha_256_iterations,
        ];
    }
};

/*
 * Get a list of SASL mechanisms that this module supports.
 *
 * For the convenience of building the FE/BE packet that lists the
 * mechanisms, the names are appended to the given StringInfo buffer,
 * separated by '\0' bytes.
 */
#[cfg_attr(not(USE_SSL), allow(unused_variables))]
unsafe extern "C" fn scram_get_mechanisms(port: *mut Port, buf: StringInfo) {
    /*
     * Advertise the mechanisms in decreasing order of importance.  So the
     * channel-binding variants go first, if they are supported.  Channel
     * binding is only supported with SSL.
     */
    #[cfg(USE_SSL)]
    if (*port).ssl_in_use {
        appendStringInfoString(buf, SCRAM_SHA_256_PLUS_NAME.as_ptr());
        appendStringInfoChar(buf, 0);
    }
    appendStringInfoString(buf, SCRAM_SHA_256_NAME.as_ptr());
    appendStringInfoChar(buf, 0);
}

/*
 * Initialize a new SCRAM authentication exchange status tracker.  This
 * needs to be called before doing any exchange.  It will be filled later
 * after the beginning of the exchange with authentication information.
 *
 * 'selected_mech' identifies the SASL mechanism that the client selected.
 * It should be one of the mechanisms that we support, as returned by
 * scram_get_mechanisms().
 *
 * 'shadow_pass' is the role's stored secret, from pg_authid.rolpassword.
 * The username was provided by the client in the startup message, and is
 * available in port->user_name.  If 'shadow_pass' is NULL, we still perform
 * an authentication exchange, but it will fail, as if an incorrect password
 * was given.
 */
unsafe extern "C" fn scram_init(
    port: *mut Port,
    selected_mech: *const c_char,
    shadow_pass: *const c_char,
) -> *mut c_void {
    pg_func!(scram_init);
    let state: *mut scram_state;
    let got_secret: bool;

    state = palloc0_object::<scram_state>();
    (*state).port = port;
    (*state).state = SCRAM_AUTH_INIT;

    /*
     * Parse the selected mechanism.
     *
     * Note that if we don't support channel binding, or if we're not using
     * SSL at all, we would not have advertised the PLUS variant in the first
     * place.  If the client nevertheless tries to select it, it's a protocol
     * violation like selecting any other SASL mechanism we don't support.
     */
    /*
     * The C's "if (PLUS && ssl_in_use) ... else" exists only under USE_SSL;
     * the if/else chain that follows it is written out under each cfg.
     */
    #[cfg(USE_SSL)]
    if strcmp(selected_mech, SCRAM_SHA_256_PLUS_NAME.as_ptr()) == 0 && (*port).ssl_in_use {
        (*state).channel_binding_in_use = true;
    } else if strcmp(selected_mech, SCRAM_SHA_256_NAME.as_ptr()) == 0 {
        (*state).channel_binding_in_use = false;
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("client selected an invalid SASL authentication mechanism")
        );
    }
    #[cfg(not(USE_SSL))]
    if strcmp(selected_mech, SCRAM_SHA_256_NAME.as_ptr()) == 0 {
        (*state).channel_binding_in_use = false;
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("client selected an invalid SASL authentication mechanism")
        );
    }

    /*
     * Parse the stored secret.
     */
    if !shadow_pass.is_null() {
        /* the PasswordType enum assigned to an int */
        let password_type: c_int = get_password_type(shadow_pass) as c_int;

        if password_type == PASSWORD_TYPE_SCRAM_SHA_256 as c_int {
            if parse_scram_secret(
                shadow_pass,
                &raw mut (*state).iterations,
                &raw mut (*state).hash_type,
                &raw mut (*state).key_length,
                &raw mut (*state).salt,
                (&raw mut (*state).StoredKey).cast::<uint8>(),
                (&raw mut (*state).ServerKey).cast::<uint8>(),
            ) {
                got_secret = true;
            } else {
                /*
                 * The password looked like a SCRAM secret, but could not be
                 * parsed.
                 */
                ereport!(
                    LOG,
                    errmsg!(
                        "invalid SCRAM secret for user \"%s\"",
                        (*(*state).port).user_name
                    )
                );
                got_secret = false;
            }
        } else {
            /*
             * The user doesn't have SCRAM secret. (You cannot do SCRAM
             * authentication with an MD5 hash.)
             */
            (*state).logdetail = psprintf!(
                _("User \"%s\" does not have a valid SCRAM secret."),
                (*(*state).port).user_name
            );
            got_secret = false;
        }
    } else {
        /*
         * The caller requested us to perform a dummy authentication.  This is
         * considered normal, since the caller requested it, so don't set log
         * detail.
         */
        got_secret = false;
    }

    /*
     * If the user did not have a valid SCRAM secret, we still go through the
     * motions with a mock one, and fail as if the client supplied an
     * incorrect password.  This is to avoid revealing information to an
     * attacker.
     */
    if !got_secret {
        mock_scram_secret(
            (*(*state).port).user_name,
            &raw mut (*state).hash_type,
            &raw mut (*state).iterations,
            &raw mut (*state).key_length,
            &raw mut (*state).salt,
            (&raw mut (*state).StoredKey).cast::<uint8>(),
            (&raw mut (*state).ServerKey).cast::<uint8>(),
        );
        (*state).doomed = true;
    }

    state as *mut c_void
}

/*
 * Continue a SCRAM authentication exchange.
 *
 * 'input' is the SCRAM payload sent by the client.  On the first call,
 * 'input' contains the "Initial Client Response" that the client sent as
 * part of the SASLInitialResponse message, or NULL if no Initial Client
 * Response was given.  (The SASL specification distinguishes between an
 * empty response and non-existing one.)  On subsequent calls, 'input'
 * cannot be NULL.  For convenience in this function, the caller must
 * ensure that there is a null terminator at input[inputlen].
 *
 * The next message to send to client is saved in 'output', for a length
 * of 'outputlen'.  In the case of an error, optionally store a palloc'd
 * string at *logdetail that will be sent to the postmaster log (but not
 * the client).
 */
unsafe extern "C" fn scram_exchange(
    opaq: *mut c_void,
    input: *const c_char,
    inputlen: c_int,
    output: *mut *mut c_char,
    outputlen: *mut c_int,
    logdetail: *mut *const c_char,
) -> c_int {
    pg_func!(scram_exchange);
    let state: *mut scram_state = opaq as *mut scram_state;
    let result: c_int;

    *output = null_mut();

    /*
     * If the client didn't include an "Initial Client Response" in the
     * SASLInitialResponse message, send an empty challenge, to which the
     * client will respond with the same data that usually comes in the
     * Initial Client Response.
     */
    if input.is_null() {
        Assert!((*state).state == SCRAM_AUTH_INIT);

        *output = pstrdup(c"".as_ptr());
        *outputlen = 0;
        return PG_SASL_EXCHANGE_CONTINUE;
    }

    /*
     * Check that the input length agrees with the string length of the input.
     * We can ignore inputlen after this.
     */
    if inputlen == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("malformed SCRAM message"),
            errdetail!("The message is empty.")
        );
    }
    /* int against size_t: the int is converted to size_t */
    if inputlen as usize != strlen(input) {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("malformed SCRAM message"),
            errdetail!("Message length does not match input length.")
        );
    }

    match (*state).state {
        SCRAM_AUTH_INIT => {
            /*
             * Initialization phase.  Receive the first message from client
             * and be sure that it parsed correctly.  Then send the challenge
             * to the client.
             */
            read_client_first_message(state, input);

            /* prepare message to send challenge */
            *output = build_server_first_message(state);

            (*state).state = SCRAM_AUTH_SALT_SENT;
            result = PG_SASL_EXCHANGE_CONTINUE;
        }

        SCRAM_AUTH_SALT_SENT => {
            /*
             * Final phase for the server.  Receive the response to the
             * challenge previously sent, verify, and let the client know that
             * everything went well (or not).
             */
            read_client_final_message(state, input);

            if !verify_final_nonce(state) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg!("invalid SCRAM response"),
                    errdetail!("Nonce does not match.")
                );
            }

            /*
             * Now check the final nonce and the client proof.
             *
             * If we performed a "mock" authentication that we knew would fail
             * from the get go, this is where we fail.
             *
             * The SCRAM specification includes an error code,
             * "invalid-proof", for authentication failure, but it also allows
             * erroring out in an application-specific way.  We choose to do
             * the latter, so that the error message for invalid password is
             * the same for all authentication methods.  The caller will call
             * ereport(), when we return PG_SASL_EXCHANGE_FAILURE with no
             * output.
             *
             * NB: the order of these checks is intentional.  We calculate the
             * client proof even in a mock authentication, even though it's
             * bound to fail, to thwart timing attacks to determine if a role
             * with the given name exists or not.
             */
            if !verify_client_proof(state) || (*state).doomed {
                result = PG_SASL_EXCHANGE_FAILURE;
            } else {
                /* Build final message for client */
                *output = build_server_final_message(state);

                /* Success! */
                result = PG_SASL_EXCHANGE_SUCCESS;
                (*state).state = SCRAM_AUTH_FINISHED;
            }
        }

        _ => {
            elog!(ERROR, "invalid SCRAM exchange state");
            /* result = PG_SASL_EXCHANGE_FAILURE; (not reached) */
        }
    }

    if result == PG_SASL_EXCHANGE_FAILURE && !(*state).logdetail.is_null() && !logdetail.is_null() {
        *logdetail = (*state).logdetail;
    }

    if !(*output).is_null() {
        /* size_t assigned to the int *outputlen */
        *outputlen = strlen(*output) as c_int;
    }

    if result == PG_SASL_EXCHANGE_SUCCESS && (*state).state == SCRAM_AUTH_FINISHED {
        memcpy(
            (&raw mut (*MyProcPort).scram_ClientKey).cast::<c_void>(),
            (&raw const (*state).ClientKey).cast::<c_void>(),
            size_of::<[uint8; SCRAM_MAX_KEY_LEN as usize]>(),
        );
        memcpy(
            (&raw mut (*MyProcPort).scram_ServerKey).cast::<c_void>(),
            (&raw const (*state).ServerKey).cast::<c_void>(),
            size_of::<[uint8; SCRAM_MAX_KEY_LEN as usize]>(),
        );
        (*MyProcPort).has_scram_keys = true;
    }

    result
}

/*
 * Construct a SCRAM secret, for storing in pg_authid.rolpassword.
 *
 * The result is palloc'd, so caller is responsible for freeing it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_be_scram_build_secret(mut password: *const c_char) -> *mut c_char {
    pg_func!(pg_be_scram_build_secret);
    let mut prep_password: *mut c_char = null_mut(); /* uninitialized in the C; pg_saslprep() sets it */
    let rc: pg_saslprep_rc;
    let mut saltbuf: [uint8; SCRAM_DEFAULT_SALT_LEN as usize] =
        [0; SCRAM_DEFAULT_SALT_LEN as usize]; /* uninitialized in the C */
    let result: *mut c_char;
    let mut errstr: *const c_char = null();

    /*
     * Normalize the password with SASLprep.  If that doesn't work, because
     * the password isn't valid UTF-8 or contains prohibited characters, just
     * proceed with the original password.  (See comments at top of file.)
     */
    rc = pg_saslprep(password, &raw mut prep_password);
    if rc == SASLPREP_SUCCESS {
        password = prep_password as *const c_char;
    }

    /* Generate random salt */
    if !pg_strong_random(
        saltbuf.as_mut_ptr() as *mut c_void,
        SCRAM_DEFAULT_SALT_LEN as usize,
    ) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INTERNAL_ERROR),
            errmsg!("could not generate random salt")
        );
    }

    result = scram_build_secret(
        PG_SHA256,
        SCRAM_SHA_256_KEY_LEN,
        saltbuf.as_ptr(),
        SCRAM_DEFAULT_SALT_LEN,
        scram_sha_256_iterations,
        password,
        &raw mut errstr,
    );

    if !prep_password.is_null() {
        pfree(prep_password as *mut c_void);
    }

    result
}

/*
 * Verify a plaintext password against a SCRAM secret.  This is used when
 * performing plaintext password authentication for a user that has a SCRAM
 * secret stored in pg_authid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn scram_verify_plain_password(
    username: *const c_char,
    mut password: *const c_char,
    secret: *const c_char,
) -> bool {
    pg_func!(scram_verify_plain_password);
    let mut encoded_salt: *mut c_char = null_mut(); /* uninitialized in the C */
    let salt: *mut uint8;
    let mut saltlen: c_int;
    let mut iterations: c_int = 0; /* uninitialized in the C */
    let mut key_length: c_int = 0;
    let mut hash_type: pg_cryptohash_type = 0; /* uninitialized in the C */
    let mut salted_password: [uint8; SCRAM_MAX_KEY_LEN as usize] = [0; SCRAM_MAX_KEY_LEN as usize]; /* uninitialized in the C */
    let mut stored_key: [uint8; SCRAM_MAX_KEY_LEN as usize] = [0; SCRAM_MAX_KEY_LEN as usize]; /* uninitialized in the C */
    let mut server_key: [uint8; SCRAM_MAX_KEY_LEN as usize] = [0; SCRAM_MAX_KEY_LEN as usize]; /* uninitialized in the C */
    let mut computed_key: [uint8; SCRAM_MAX_KEY_LEN as usize] = [0; SCRAM_MAX_KEY_LEN as usize]; /* uninitialized in the C */
    let mut prep_password: *mut c_char = null_mut(); /* uninitialized in the C; pg_saslprep() sets it */
    let rc: pg_saslprep_rc;
    let mut errstr: *const c_char = null();

    if !parse_scram_secret(
        secret,
        &raw mut iterations,
        &raw mut hash_type,
        &raw mut key_length,
        &raw mut encoded_salt,
        stored_key.as_mut_ptr(),
        server_key.as_mut_ptr(),
    ) {
        /*
         * The password looked like a SCRAM secret, but could not be parsed.
         */
        ereport!(
            LOG,
            errmsg!("invalid SCRAM secret for user \"%s\"", username)
        );
        return false;
    }

    /* the size_t length converted to int by the argument passing */
    saltlen = pg_b64_dec_len(strlen(encoded_salt) as c_int);
    salt = palloc(saltlen as Size) as *mut uint8;
    saltlen = pg_b64_decode(encoded_salt, strlen(encoded_salt) as c_int, salt, saltlen);
    if saltlen < 0 {
        ereport!(
            LOG,
            errmsg!("invalid SCRAM secret for user \"%s\"", username)
        );
        return false;
    }

    /* Normalize the password */
    rc = pg_saslprep(password, &raw mut prep_password);
    if rc == SASLPREP_SUCCESS {
        password = prep_password;
    }

    /* Compute Server Key based on the user-supplied plaintext password */
    if scram_SaltedPassword(
        password,
        hash_type,
        key_length,
        salt,
        saltlen,
        iterations,
        salted_password.as_mut_ptr(),
        &raw mut errstr,
    ) < 0
        || scram_ServerKey(
            salted_password.as_ptr(),
            hash_type,
            key_length,
            computed_key.as_mut_ptr(),
            &raw mut errstr,
        ) < 0
    {
        elog!(ERROR, "could not compute server key: %s", errstr);
    }

    if !prep_password.is_null() {
        pfree(prep_password as *mut c_void);
    }

    /*
     * Compare the secret's Server Key with the one computed from the
     * user-supplied password.
     */
    /* the int key_length converted to size_t by the argument passing */
    timingsafe_bcmp(
        computed_key.as_ptr() as *const c_void,
        server_key.as_ptr() as *const c_void,
        key_length as usize,
    ) == 0
}

/*
 * Parse and validate format of given SCRAM secret.
 *
 * On success, the iteration count, salt, stored key, and server key are
 * extracted from the secret, and returned to the caller.  For 'stored_key'
 * and 'server_key', the caller must pass pre-allocated buffers of size
 * SCRAM_MAX_KEY_LEN.  Salt is returned as a base64-encoded, null-terminated
 * string.  The buffer for the salt is palloc'd by this function.
 *
 * Returns true if the SCRAM secret has been parsed, and false otherwise.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parse_scram_secret(
    secret: *const c_char,
    iterations: *mut c_int,
    hash_type: *mut pg_cryptohash_type,
    key_length: *mut c_int,
    salt: *mut *mut c_char,
    stored_key: *mut uint8,
    server_key: *mut uint8,
) -> bool {
    let mut v: *mut c_char;
    let mut p: *mut c_char = null_mut(); /* uninitialized in the C; strtol() sets it */
    let scheme_str: *mut c_char;
    let salt_str: *mut c_char;
    let iterations_str: *mut c_char;
    let storedkey_str: *mut c_char;
    let serverkey_str: *mut c_char;
    let mut decoded_len: c_int;
    let decoded_salt_buf: *mut uint8;
    let decoded_stored_buf: *mut uint8;
    let decoded_server_buf: *mut uint8;

    /* goto invalid_secret is a break out of this block */
    'invalid_secret: {
        /*
         * The secret is of form:
         *
         * SCRAM-SHA-256$<iterations>:<salt>$<storedkey>:<serverkey>
         */
        v = pstrdup(secret);
        scheme_str = strsep(&raw mut v, c"$".as_ptr());
        if v.is_null() {
            break 'invalid_secret;
        }
        iterations_str = strsep(&raw mut v, c":".as_ptr());
        if v.is_null() {
            break 'invalid_secret;
        }
        salt_str = strsep(&raw mut v, c"$".as_ptr());
        if v.is_null() {
            break 'invalid_secret;
        }
        storedkey_str = strsep(&raw mut v, c":".as_ptr());
        if v.is_null() {
            break 'invalid_secret;
        }
        serverkey_str = v;

        /* Parse the fields */
        if strcmp(scheme_str, c"SCRAM-SHA-256".as_ptr()) != 0 {
            break 'invalid_secret;
        }
        *hash_type = PG_SHA256;
        *key_length = SCRAM_SHA_256_KEY_LEN;

        *errno() = 0;
        /* the long result assigned to the int *iterations */
        *iterations = strtol(iterations_str, &raw mut p, 10) as c_int;
        if *p != 0 || *errno() != 0 {
            break 'invalid_secret;
        }

        /*
         * Verify that the salt is in Base64-encoded format, by decoding it,
         * although we return the encoded version to the caller.
         */
        /* each size_t length converted to int by the argument passing */
        decoded_len = pg_b64_dec_len(strlen(salt_str) as c_int);
        decoded_salt_buf = palloc(decoded_len as Size) as *mut uint8;
        decoded_len = pg_b64_decode(
            salt_str,
            strlen(salt_str) as c_int,
            decoded_salt_buf,
            decoded_len,
        );
        if decoded_len < 0 {
            break 'invalid_secret;
        }
        *salt = pstrdup(salt_str);

        /*
         * Decode StoredKey and ServerKey.
         */
        decoded_len = pg_b64_dec_len(strlen(storedkey_str) as c_int);
        decoded_stored_buf = palloc(decoded_len as Size) as *mut uint8;
        decoded_len = pg_b64_decode(
            storedkey_str,
            strlen(storedkey_str) as c_int,
            decoded_stored_buf,
            decoded_len,
        );
        if decoded_len != *key_length {
            break 'invalid_secret;
        }
        memcpy(
            stored_key as *mut c_void,
            decoded_stored_buf as *const c_void,
            *key_length as usize,
        );

        decoded_len = pg_b64_dec_len(strlen(serverkey_str) as c_int);
        decoded_server_buf = palloc(decoded_len as Size) as *mut uint8;
        decoded_len = pg_b64_decode(
            serverkey_str,
            strlen(serverkey_str) as c_int,
            decoded_server_buf,
            decoded_len,
        );
        if decoded_len != *key_length {
            break 'invalid_secret;
        }
        memcpy(
            server_key as *mut c_void,
            decoded_server_buf as *const c_void,
            *key_length as usize,
        );

        return true;
    }

    /* invalid_secret: */
    *salt = null_mut();
    false
}

/*
 * Generate plausible SCRAM secret parameters for mock authentication.
 *
 * In a normal authentication, these are extracted from the secret
 * stored in the server.  This function generates values that look
 * realistic, for when there is no stored secret, using SCRAM-SHA-256.
 *
 * Like in parse_scram_secret(), for 'stored_key' and 'server_key', the
 * caller must pass pre-allocated buffers of size SCRAM_MAX_KEY_LEN, and
 * the buffer for the salt is palloc'd by this function.
 */
unsafe fn mock_scram_secret(
    username: *const c_char,
    hash_type: *mut pg_cryptohash_type,
    iterations: *mut c_int,
    key_length: *mut c_int,
    salt: *mut *mut c_char,
    stored_key: *mut uint8,
    server_key: *mut uint8,
) {
    pg_func!(mock_scram_secret);
    let raw_salt: *mut uint8;
    let encoded_salt: *mut c_char;
    let mut encoded_len: c_int;

    /* Enforce the use of SHA-256, which would be realistic enough */
    *hash_type = PG_SHA256;
    *key_length = SCRAM_SHA_256_KEY_LEN;

    /*
     * Generate deterministic salt.
     *
     * Note that we cannot reveal any information to an attacker here so the
     * error messages need to remain generic.  This should never fail anyway
     * as the salt generated for mock authentication uses the cluster's nonce
     * value.
     */
    raw_salt = scram_mock_salt(username, *hash_type, *key_length);
    if raw_salt.is_null() {
        elog!(ERROR, "could not encode salt");
    }

    encoded_len = pg_b64_enc_len(SCRAM_DEFAULT_SALT_LEN);
    /* don't forget the zero-terminator */
    /* encoded_len is the encoded length of a constant salt length here */
    encoded_salt = palloc((encoded_len + 1) as Size) as *mut c_char;
    encoded_len = pg_b64_encode(raw_salt, SCRAM_DEFAULT_SALT_LEN, encoded_salt, encoded_len);

    if encoded_len < 0 {
        elog!(ERROR, "could not encode salt");
    }
    *encoded_salt.offset(encoded_len as isize) = 0;

    *salt = encoded_salt;
    *iterations = scram_sha_256_iterations;

    /* StoredKey and ServerKey are not used in a doomed authentication */
    memset(stored_key as *mut c_void, 0, SCRAM_MAX_KEY_LEN as usize);
    memset(server_key as *mut c_void, 0, SCRAM_MAX_KEY_LEN as usize);
}

/*
 * Read the value in a given SCRAM exchange message for given attribute.
 */
unsafe fn read_attr_value(input: *mut *mut c_char, attr: c_char) -> *mut c_char {
    pg_func!(read_attr_value);
    let mut begin: *mut c_char = *input;
    let mut end: *mut c_char;

    if *begin != attr {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("malformed SCRAM message"),
            errdetail!(
                "Expected attribute \"%c\" but found \"%s\".",
                attr as c_int,
                sanitize_char(*begin)
            )
        );
    }
    begin = begin.offset(1);

    if *begin != b'=' as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("malformed SCRAM message"),
            errdetail!(
                "Expected character \"=\" for attribute \"%c\".",
                attr as c_int
            )
        );
    }
    begin = begin.offset(1);

    end = begin;
    while *end != 0 && *end != b',' as c_char {
        end = end.offset(1);
    }

    if *end != 0 {
        *end = 0;
        *input = end.offset(1);
    } else {
        *input = end;
    }

    begin
}

unsafe fn is_scram_printable(mut p: *mut c_char) -> bool {
    /*------
     * Printable characters, as defined by SCRAM spec: (RFC 5802)
     *
     *	printable		= %x21-2B / %x2D-7E
     *					  ;; Printable ASCII except ",".
     *					  ;; Note that any "printable" is also
     *					  ;; a valid "value".
     *------
     */
    /* char promoted to int for each comparison, as in the C */
    while *p != 0 {
        if (*p as c_int) < 0x21 || (*p as c_int) > 0x7E || (*p as c_int) == 0x2C
        /* comma */
        {
            return false;
        }
        p = p.offset(1);
    }
    true
}

/*
 * Convert an arbitrary byte to printable form.  For error messages.
 *
 * If it's a printable ASCII character, print it as a single character.
 * otherwise, print it in hex.
 *
 * The returned pointer points to a static buffer.
 */
unsafe fn sanitize_char(c: c_char) -> *mut c_char {
    static mut buf: [c_char; 5] = [0; 5];

    if (c as c_int) >= 0x21 && (c as c_int) <= 0x7E {
        snprintf!(
            (&raw mut buf).cast::<c_char>(),
            size_of::<[c_char; 5]>(),
            "'%c'",
            c as c_int
        );
    } else {
        /* (unsigned char) c, promoted to int, for %x */
        snprintf!(
            (&raw mut buf).cast::<c_char>(),
            size_of::<[c_char; 5]>(),
            "0x%02x",
            c as c_uchar as c_uint
        );
    }
    (&raw mut buf).cast::<c_char>()
}

/*
 * Convert an arbitrary string to printable form, for error messages.
 *
 * Anything that's not a printable ASCII character is replaced with
 * '?', and the string is truncated at 30 characters.
 *
 * The returned pointer points to a static buffer.
 */
unsafe fn sanitize_str(s: *const c_char) -> *mut c_char {
    static mut buf: [c_char; 30 + 1] = [0; 30 + 1];
    let mut i: c_int;

    /* int against size_t: i is converted to size_t */
    i = 0;
    while (i as usize) < size_of::<[c_char; 30 + 1]>() - 1 {
        let c: c_char = *s.offset(i as isize);

        if c == 0 {
            break;
        }

        if (c as c_int) >= 0x21 && (c as c_int) <= 0x7E {
            *(&raw mut buf).cast::<c_char>().offset(i as isize) = c;
        } else {
            *(&raw mut buf).cast::<c_char>().offset(i as isize) = b'?' as c_char;
        }
        i += 1;
    }
    *(&raw mut buf).cast::<c_char>().offset(i as isize) = 0;
    (&raw mut buf).cast::<c_char>()
}

/*
 * Read the next attribute and value in a SCRAM exchange message.
 *
 * The attribute character is set in *attr_p, the attribute value is the
 * return value.
 */
unsafe fn read_any_attr(input: *mut *mut c_char, attr_p: *mut c_char) -> *mut c_char {
    pg_func!(read_any_attr);
    let mut begin: *mut c_char = *input;
    let mut end: *mut c_char;
    let attr: c_char = *begin;

    if attr == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("malformed SCRAM message"),
            errdetail!("Attribute expected, but found end of string.")
        );
    }

    /*------
     * attr-val		   = ALPHA "=" value
     *					 ;; Generic syntax of any attribute sent
     *					 ;; by server or client
     *------
     */
    if !((attr >= b'A' as c_char && attr <= b'Z' as c_char)
        || (attr >= b'a' as c_char && attr <= b'z' as c_char))
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("malformed SCRAM message"),
            errdetail!(
                "Attribute expected, but found invalid character \"%s\".",
                sanitize_char(attr)
            )
        );
    }
    if !attr_p.is_null() {
        *attr_p = attr;
    }
    begin = begin.offset(1);

    if *begin != b'=' as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("malformed SCRAM message"),
            errdetail!(
                "Expected character \"=\" for attribute \"%c\".",
                attr as c_int
            )
        );
    }
    begin = begin.offset(1);

    end = begin;
    while *end != 0 && *end != b',' as c_char {
        end = end.offset(1);
    }

    if *end != 0 {
        *end = 0;
        *input = end.offset(1);
    } else {
        *input = end;
    }

    begin
}

/*
 * Read and parse the first message from client in the context of a SCRAM
 * authentication exchange message.
 *
 * At this stage, any errors will be reported directly with ereport(ERROR).
 */
unsafe fn read_client_first_message(state: *mut scram_state, input: *const c_char) {
    pg_func!(read_client_first_message);
    let mut p: *mut c_char = pstrdup(input);
    let channel_binding_type: *mut c_char;

    /*------
     * The syntax for the client-first-message is: (RFC 5802)
     *
     * saslname		   = 1*(value-safe-char / "=2C" / "=3D")
     *					 ;; Conforms to <value>.
     *
     * authzid		   = "a=" saslname
     *					 ;; Protocol specific.
     *
     * cb-name		   = 1*(ALPHA / DIGIT / "." / "-")
     *					  ;; See RFC 5056, Section 7.
     *					  ;; E.g., "tls-server-end-point" or
     *					  ;; "tls-unique".
     *
     * gs2-cbind-flag  = ("p=" cb-name) / "n" / "y"
     *					 ;; "n" -> client doesn't support channel binding.
     *					 ;; "y" -> client does support channel binding
     *					 ;;		   but thinks the server does not.
     *					 ;; "p" -> client requires channel binding.
     *					 ;; The selected channel binding follows "p=".
     *
     * gs2-header	   = gs2-cbind-flag "," [ authzid ] ","
     *					 ;; GS2 header for SCRAM
     *					 ;; (the actual GS2 header includes an optional
     *					 ;; flag to indicate that the GSS mechanism is not
     *					 ;; "standard", but since SCRAM is "standard", we
     *					 ;; don't include that flag).
     *
     * username		   = "n=" saslname
     *					 ;; Usernames are prepared using SASLprep.
     *
     * reserved-mext  = "m=" 1*(value-char)
     *					 ;; Reserved for signaling mandatory extensions.
     *					 ;; The exact syntax will be defined in
     *					 ;; the future.
     *
     * nonce		   = "r=" c-nonce [s-nonce]
     *					 ;; Second part provided by server.
     *
     * c-nonce		   = printable
     *
     * client-first-message-bare =
     *					 [reserved-mext ","]
     *					 username "," nonce ["," extensions]
     *
     * client-first-message =
     *					 gs2-header client-first-message-bare
     *
     * For example:
     * n,,n=user,r=fyko+d2lbbFgONRv9qkxdawL
     *
     * The "n,," in the beginning means that the client doesn't support
     * channel binding, and no authzid is given.  "n=user" is the username.
     * However, in PostgreSQL the username is sent in the startup packet, and
     * the username in the SCRAM exchange is ignored.  libpq always sends it
     * as an empty string.  The last part, "r=fyko+d2lbbFgONRv9qkxdawL" is
     * the client nonce.
     *------
     */

    /*
     * Read gs2-cbind-flag.  (For details see also RFC 5802 Section 6 "Channel
     * Binding".)
     */
    (*state).cbind_flag = *p;
    match *p as u8 {
        b'n' => {
            /*
             * The client does not support channel binding or has simply
             * decided to not use it.  In that case just let it go.
             */
            if (*state).channel_binding_in_use {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg!("malformed SCRAM message"),
                    errdetail!(
                        "The client selected SCRAM-SHA-256-PLUS, but the SCRAM message does not include channel binding data."
                    )
                );
            }

            p = p.offset(1);
            if *p != b',' as c_char {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg!("malformed SCRAM message"),
                    errdetail!(
                        "Comma expected, but found character \"%s\".",
                        sanitize_char(*p)
                    )
                );
            }
            p = p.offset(1);
        }
        b'y' => {
            /*
             * The client supports channel binding and thinks that the server
             * does not.  In this case, the server must fail authentication if
             * it supports channel binding.
             */
            if (*state).channel_binding_in_use {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg!("malformed SCRAM message"),
                    errdetail!(
                        "The client selected SCRAM-SHA-256-PLUS, but the SCRAM message does not include channel binding data."
                    )
                );
            }

            #[cfg(USE_SSL)]
            if (*(*state).port).ssl_in_use {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_AUTHORIZATION_SPECIFICATION),
                    errmsg!("SCRAM channel binding negotiation error"),
                    errdetail!(
                        "The client supports SCRAM channel binding but thinks the server does not.  However, this server does support channel binding."
                    )
                );
            }
            p = p.offset(1);
            if *p != b',' as c_char {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg!("malformed SCRAM message"),
                    errdetail!(
                        "Comma expected, but found character \"%s\".",
                        sanitize_char(*p)
                    )
                );
            }
            p = p.offset(1);
        }
        b'p' => {
            /*
             * The client requires channel binding.  Channel binding type
             * follows, e.g., "p=tls-server-end-point".
             */
            if !(*state).channel_binding_in_use {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg!("malformed SCRAM message"),
                    errdetail!(
                        "The client selected SCRAM-SHA-256 without channel binding, but the SCRAM message includes channel binding data."
                    )
                );
            }

            channel_binding_type = read_attr_value(&raw mut p, b'p' as c_char);

            /*
             * The only channel binding type we support is
             * tls-server-end-point.
             */
            if strcmp(channel_binding_type, c"tls-server-end-point".as_ptr()) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg!(
                        "unsupported SCRAM channel-binding type \"%s\"",
                        sanitize_str(channel_binding_type)
                    )
                );
            }
        }
        _ => {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROTOCOL_VIOLATION),
                errmsg!("malformed SCRAM message"),
                errdetail!("Unexpected channel-binding flag \"%s\".", sanitize_char(*p))
            );
        }
    }

    /*
     * Forbid optional authzid (authorization identity).  We don't support it.
     */
    if *p == b'a' as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("client uses authorization identity, but it is not supported")
        );
    }
    if *p != b',' as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("malformed SCRAM message"),
            errdetail!(
                "Unexpected attribute \"%s\" in client-first-message.",
                sanitize_char(*p)
            )
        );
    }
    p = p.offset(1);

    (*state).client_first_message_bare = pstrdup(p);

    /*
     * Any mandatory extensions would go here.  We don't support any.
     *
     * RFC 5802 specifies error code "e=extensions-not-supported" for this,
     * but it can only be sent in the server-final message.  We prefer to fail
     * immediately (which the RFC also allows).
     */
    if *p == b'm' as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("client requires an unsupported SCRAM extension")
        );
    }

    /*
     * Read username.  Note: this is ignored.  We use the username from the
     * startup message instead, still it is kept around if provided as it
     * proves to be useful for debugging purposes.
     */
    (*state).client_username = read_attr_value(&raw mut p, b'n' as c_char);

    /* read nonce and check that it is made of only printable characters */
    (*state).client_nonce = read_attr_value(&raw mut p, b'r' as c_char);
    if !is_scram_printable((*state).client_nonce) {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("non-printable characters in SCRAM nonce")
        );
    }

    /*
     * There can be any number of optional extensions after this.  We don't
     * support any extensions, so ignore them.
     */
    while *p != 0 {
        read_any_attr(&raw mut p, null_mut());
    }

    /* success! */
}

/*
 * Verify the final nonce contained in the last message received from
 * client in an exchange.
 */
unsafe fn verify_final_nonce(state: *mut scram_state) -> bool {
    /* each size_t length assigned to an int */
    let client_nonce_len: c_int = strlen((*state).client_nonce) as c_int;
    let server_nonce_len: c_int = strlen((*state).server_nonce) as c_int;
    let final_nonce_len: c_int = strlen((*state).client_final_nonce) as c_int;

    /* lengths from the client's messages: int + int, wrapping as in the C */
    if final_nonce_len != client_nonce_len.wrapping_add(server_nonce_len) {
        return false;
    }
    /* each int length converted to size_t by the argument passing */
    if timingsafe_bcmp(
        (*state).client_final_nonce as *const c_void,
        (*state).client_nonce as *const c_void,
        client_nonce_len as usize,
    ) != 0
    {
        return false;
    }
    if timingsafe_bcmp(
        (*state)
            .client_final_nonce
            .offset(client_nonce_len as isize) as *const c_void,
        (*state).server_nonce as *const c_void,
        server_nonce_len as usize,
    ) != 0
    {
        return false;
    }

    true
}

/*
 * Verify the client proof contained in the last message received from
 * client in an exchange.  Returns true if the verification is a success,
 * or false for a failure.
 */
#[allow(clippy::needless_bool)]
unsafe fn verify_client_proof(state: *mut scram_state) -> bool {
    pg_func!(verify_client_proof);
    let mut ClientSignature: [uint8; SCRAM_MAX_KEY_LEN as usize] = [0; SCRAM_MAX_KEY_LEN as usize]; /* uninitialized in the C */
    let mut client_StoredKey: [uint8; SCRAM_MAX_KEY_LEN as usize] = [0; SCRAM_MAX_KEY_LEN as usize]; /* uninitialized in the C */
    let ctx: *mut pg_hmac_ctx = pg_hmac_create((*state).hash_type);
    let mut i: c_int;
    let mut errstr: *const c_char = null();

    /*
     * Calculate ClientSignature.  Note that we don't log directly a failure
     * here even when processing the calculations as this could involve a mock
     * authentication.
     */
    /* the int key_length converted to size_t by the argument passing */
    if pg_hmac_init(
        ctx,
        (&raw const (*state).StoredKey).cast::<uint8>(),
        (*state).key_length as usize,
    ) < 0
        || pg_hmac_update(
            ctx,
            (*state).client_first_message_bare as *const uint8,
            strlen((*state).client_first_message_bare),
        ) < 0
        || pg_hmac_update(ctx, c",".as_ptr() as *const uint8, 1) < 0
        || pg_hmac_update(
            ctx,
            (*state).server_first_message as *const uint8,
            strlen((*state).server_first_message),
        ) < 0
        || pg_hmac_update(ctx, c",".as_ptr() as *const uint8, 1) < 0
        || pg_hmac_update(
            ctx,
            (*state).client_final_message_without_proof as *const uint8,
            strlen((*state).client_final_message_without_proof),
        ) < 0
        || pg_hmac_final(
            ctx,
            ClientSignature.as_mut_ptr(),
            (*state).key_length as usize,
        ) < 0
    {
        elog!(
            ERROR,
            "could not calculate client signature: %s",
            pg_hmac_error(ctx)
        );
    }

    pg_hmac_free(ctx);

    /* Extract the ClientKey that the client calculated from the proof */
    i = 0;
    while i < (*state).key_length {
        *(&raw mut (*state).ClientKey)
            .cast::<uint8>()
            .offset(i as isize) = *(&raw const (*state).ClientProof)
            .cast::<uint8>()
            .offset(i as isize)
            ^ *ClientSignature.as_ptr().offset(i as isize);
        i += 1;
    }

    /* Hash it one more time, and compare with StoredKey */
    if scram_H(
        (&raw const (*state).ClientKey).cast::<uint8>(),
        (*state).hash_type,
        (*state).key_length,
        client_StoredKey.as_mut_ptr(),
        &raw mut errstr,
    ) < 0
    {
        elog!(ERROR, "could not hash stored key: %s", errstr);
    }

    if timingsafe_bcmp(
        client_StoredKey.as_ptr() as *const c_void,
        (&raw const (*state).StoredKey).cast::<c_void>(),
        (*state).key_length as usize,
    ) != 0
    {
        return false;
    }

    true
}

/*
 * Build the first server-side message sent to the client in a SCRAM
 * communication exchange.
 */
unsafe fn build_server_first_message(state: *mut scram_state) -> *mut c_char {
    pg_func!(build_server_first_message);
    /*------
     * The syntax for the server-first-message is: (RFC 5802)
     *
     * server-first-message =
     *					 [reserved-mext ","] nonce "," salt ","
     *					 iteration-count ["," extensions]
     *
     * nonce		   = "r=" c-nonce [s-nonce]
     *					 ;; Second part provided by server.
     *
     * c-nonce		   = printable
     *
     * s-nonce		   = printable
     *
     * salt			   = "s=" base64
     *
     * iteration-count = "i=" posit-number
     *					 ;; A positive number.
     *
     * Example:
     *
     * r=fyko+d2lbbFgONRv9qkxdawL3rfcNHYJY1ZVvWVs7j,s=QSXCR+Q6sek8bf92,i=4096
     *------
     */

    /*
     * Per the spec, the nonce may consist of any printable ASCII characters.
     * For convenience, however, we don't use the whole range available,
     * rather, we generate some random bytes, and base64 encode them.
     */
    let mut raw_nonce: [uint8; SCRAM_RAW_NONCE_LEN as usize] = [0; SCRAM_RAW_NONCE_LEN as usize]; /* uninitialized in the C */
    let mut encoded_len: c_int;

    if !pg_strong_random(
        raw_nonce.as_mut_ptr() as *mut c_void,
        SCRAM_RAW_NONCE_LEN as usize,
    ) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INTERNAL_ERROR),
            errmsg!("could not generate random nonce")
        );
    }

    encoded_len = pg_b64_enc_len(SCRAM_RAW_NONCE_LEN);
    /* don't forget the zero-terminator */
    /* encoded_len is the encoded length of a constant nonce length here */
    (*state).server_nonce = palloc((encoded_len + 1) as Size) as *mut c_char;
    encoded_len = pg_b64_encode(
        raw_nonce.as_ptr(),
        SCRAM_RAW_NONCE_LEN,
        (*state).server_nonce,
        encoded_len,
    );
    if encoded_len < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INTERNAL_ERROR),
            errmsg!("could not encode random nonce")
        );
    }
    *(*state).server_nonce.offset(encoded_len as isize) = 0;

    (*state).server_first_message = psprintf!(
        "r=%s%s,s=%s,i=%d",
        (*state).client_nonce,
        (*state).server_nonce,
        (*state).salt,
        (*state).iterations
    );

    pstrdup((*state).server_first_message)
}

/*
 * Read and parse the final message received from client.
 */
unsafe fn read_client_final_message(state: *mut scram_state, input: *const c_char) {
    pg_func!(read_client_final_message);
    let mut attr: c_char = 0; /* uninitialized in the C; read_any_attr() sets it */
    let channel_binding: *mut c_char;
    let mut value: *mut c_char;
    let begin: *mut c_char;
    let mut proof: *mut c_char;
    let mut p: *mut c_char;
    let client_proof: *mut uint8;
    let client_proof_len: c_int;

    p = pstrdup(input);
    begin = p;

    /*------
     * The syntax for the server-first-message is: (RFC 5802)
     *
     * gs2-header	   = gs2-cbind-flag "," [ authzid ] ","
     *					 ;; GS2 header for SCRAM
     *					 ;; (the actual GS2 header includes an optional
     *					 ;; flag to indicate that the GSS mechanism is not
     *					 ;; "standard", but since SCRAM is "standard", we
     *					 ;; don't include that flag).
     *
     * cbind-input	 = gs2-header [ cbind-data ]
     *					 ;; cbind-data MUST be present for
     *					 ;; gs2-cbind-flag of "p" and MUST be absent
     *					 ;; for "y" or "n".
     *
     * channel-binding = "c=" base64
     *					 ;; base64 encoding of cbind-input.
     *
     * proof		   = "p=" base64
     *
     * client-final-message-without-proof =
     *					 channel-binding "," nonce [","
     *					 extensions]
     *
     * client-final-message =
     *					 client-final-message-without-proof "," proof
     *------
     */

    /*
     * Read channel binding.  This repeats the channel-binding flags and is
     * then followed by the actual binding data depending on the type.
     */
    channel_binding = read_attr_value(&raw mut p, b'c' as c_char);
    if (*state).channel_binding_in_use {
        #[cfg(USE_SSL)]
        {
            #[allow(unused_assignments)]
            let mut cbind_data: *const c_char = null();
            let mut cbind_data_len: usize = 0;
            let cbind_header_len: usize;
            let cbind_input: *mut c_char;
            let cbind_input_len: usize;
            let b64_message: *mut c_char;
            let mut b64_message_len: c_int;

            Assert!((*state).cbind_flag == b'p' as c_char);

            /* Fetch hash data of server's SSL certificate */
            cbind_data = be_tls_get_certificate_hash((*state).port, &raw mut cbind_data_len);

            /* should not happen */
            if cbind_data.is_null() || cbind_data_len == 0 {
                elog!(ERROR, "could not get server certificate hash");
            }

            cbind_header_len = strlen(c"p=tls-server-end-point,,".as_ptr()); /* p=type,, */
            /* the length of a certificate hash, from the server: size_t + size_t */
            cbind_input_len = cbind_header_len.wrapping_add(cbind_data_len);
            cbind_input = palloc(cbind_input_len) as *mut c_char;
            snprintf!(cbind_input, cbind_input_len, "p=tls-server-end-point,,");
            memcpy(
                cbind_input.add(cbind_header_len) as *mut c_void,
                cbind_data as *const c_void,
                cbind_data_len,
            );

            /* the size_t length converted to int by the argument passing */
            b64_message_len = pg_b64_enc_len(cbind_input_len as c_int);
            /* don't forget the zero-terminator */
            b64_message = palloc(b64_message_len.wrapping_add(1) as Size) as *mut c_char;
            b64_message_len = pg_b64_encode(
                cbind_input as *const uint8,
                cbind_input_len as c_int,
                b64_message,
                b64_message_len,
            );
            if b64_message_len < 0 {
                elog!(ERROR, "could not encode channel binding data");
            }
            *b64_message.offset(b64_message_len as isize) = 0;

            /*
             * Compare the value sent by the client with the value expected by the
             * server.
             */
            if strcmp(channel_binding, b64_message) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_AUTHORIZATION_SPECIFICATION),
                    errmsg!("SCRAM channel binding check failed")
                );
            }
        }
        #[cfg(not(USE_SSL))]
        {
            /* shouldn't happen, because we checked this earlier already */
            elog!(ERROR, "channel binding not supported by this build");
        }
    } else {
        /*
         * If we are not using channel binding, the binding data is expected
         * to always be "biws", which is "n,," base64-encoded, or "eSws",
         * which is "y,,".  We also have to check whether the flag is the same
         * one that the client originally sent.
         */
        if !(strcmp(channel_binding, c"biws".as_ptr()) == 0
            && (*state).cbind_flag == b'n' as c_char)
            && !(strcmp(channel_binding, c"eSws".as_ptr()) == 0
                && (*state).cbind_flag == b'y' as c_char)
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROTOCOL_VIOLATION),
                errmsg!("unexpected SCRAM channel-binding attribute in client-final-message")
            );
        }
    }

    (*state).client_final_nonce = read_attr_value(&raw mut p, b'r' as c_char);

    /* ignore optional extensions, read until we find "p" attribute */
    loop {
        proof = p.offset(-1);
        value = read_any_attr(&raw mut p, &raw mut attr);
        if !(attr != b'p' as c_char) {
            break;
        }
    }

    /* the size_t length converted to int by the argument passing */
    client_proof_len = pg_b64_dec_len(strlen(value) as c_int);
    client_proof = palloc(client_proof_len as Size) as *mut uint8;
    if pg_b64_decode(
        value,
        strlen(value) as c_int,
        client_proof,
        client_proof_len,
    ) != (*state).key_length
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("malformed SCRAM message"),
            errdetail!("Malformed proof in client-final-message.")
        );
    }
    memcpy(
        (&raw mut (*state).ClientProof).cast::<c_void>(),
        client_proof as *const c_void,
        (*state).key_length as usize,
    );
    pfree(client_proof as *mut c_void);

    if *p != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("malformed SCRAM message"),
            errdetail!("Garbage found at the end of client-final-message.")
        );
    }

    /*
     * proof - begin is a ptrdiff_t, the offset of the proof in the message:
     * at least 0, and + 1 cannot overflow it.
     */
    (*state).client_final_message_without_proof =
        palloc((proof.offset_from(begin) + 1) as Size) as *mut c_char;
    memcpy(
        (*state).client_final_message_without_proof as *mut c_void,
        input as *const c_void,
        proof.offset_from(begin) as usize,
    );
    *(*state)
        .client_final_message_without_proof
        .offset(proof.offset_from(begin)) = 0;
}

/*
 * Build the final server-side message of an exchange.
 */
unsafe fn build_server_final_message(state: *mut scram_state) -> *mut c_char {
    pg_func!(build_server_final_message);
    let mut ServerSignature: [uint8; SCRAM_MAX_KEY_LEN as usize] = [0; SCRAM_MAX_KEY_LEN as usize]; /* uninitialized in the C */
    let server_signature_base64: *mut c_char;
    let mut siglen: c_int;
    let ctx: *mut pg_hmac_ctx = pg_hmac_create((*state).hash_type);

    /* calculate ServerSignature */
    /* the int key_length converted to size_t by the argument passing */
    if pg_hmac_init(
        ctx,
        (&raw const (*state).ServerKey).cast::<uint8>(),
        (*state).key_length as usize,
    ) < 0
        || pg_hmac_update(
            ctx,
            (*state).client_first_message_bare as *const uint8,
            strlen((*state).client_first_message_bare),
        ) < 0
        || pg_hmac_update(ctx, c",".as_ptr() as *const uint8, 1) < 0
        || pg_hmac_update(
            ctx,
            (*state).server_first_message as *const uint8,
            strlen((*state).server_first_message),
        ) < 0
        || pg_hmac_update(ctx, c",".as_ptr() as *const uint8, 1) < 0
        || pg_hmac_update(
            ctx,
            (*state).client_final_message_without_proof as *const uint8,
            strlen((*state).client_final_message_without_proof),
        ) < 0
        || pg_hmac_final(
            ctx,
            ServerSignature.as_mut_ptr(),
            (*state).key_length as usize,
        ) < 0
    {
        elog!(
            ERROR,
            "could not calculate server signature: %s",
            pg_hmac_error(ctx)
        );
    }

    pg_hmac_free(ctx);

    siglen = pg_b64_enc_len((*state).key_length);
    /* don't forget the zero-terminator */
    /* siglen is the encoded length of a digest length here */
    server_signature_base64 = palloc((siglen + 1) as Size) as *mut c_char;
    siglen = pg_b64_encode(
        ServerSignature.as_ptr(),
        (*state).key_length,
        server_signature_base64,
        siglen,
    );
    if siglen < 0 {
        elog!(ERROR, "could not encode server signature");
    }
    *server_signature_base64.offset(siglen as isize) = 0;

    /*------
     * The syntax for the server-final-message is: (RFC 5802)
     *
     * verifier		   = "v=" base64
     *					 ;; base-64 encoded ServerSignature.
     *
     * server-final-message = (server-error / verifier)
     *					 ["," extensions]
     *
     *------
     */
    psprintf!("v=%s", server_signature_base64)
}

/*
 * Deterministically generate salt for mock authentication, using a SHA256
 * hash based on the username and a cluster-level secret key.  Returns a
 * pointer to a static buffer of size SCRAM_DEFAULT_SALT_LEN, or NULL.
 */
unsafe fn scram_mock_salt(
    username: *const c_char,
    hash_type: pg_cryptohash_type,
    key_length: c_int,
) -> *mut uint8 {
    pg_func!(scram_mock_salt);
    let ctx: *mut pg_cryptohash_ctx;
    static mut sha_digest: [uint8; SCRAM_MAX_KEY_LEN as usize] = [0; SCRAM_MAX_KEY_LEN as usize];
    let mock_auth_nonce: *mut c_char = GetMockAuthenticationNonce();

    /*
     * Generate salt using a SHA256 hash of the username and the cluster's
     * mock authentication nonce.  (This works as long as the salt length is
     * not larger than the SHA256 digest length.  If the salt is smaller, the
     * caller will just ignore the extra data.)
     */
    const _: () = assert!(
        PG_SHA256_DIGEST_LENGTH >= SCRAM_DEFAULT_SALT_LEN,
        "salt length greater than SHA256 digest length"
    );

    /*
     * This may be worth refreshing if support for more hash methods is\
     * added.
     */
    Assert!(hash_type == PG_SHA256);

    ctx = pg_cryptohash_create(hash_type);
    /* the int lengths converted to size_t by the argument passing */
    if pg_cryptohash_init(ctx) < 0
        || pg_cryptohash_update(ctx, username as *const uint8, strlen(username)) < 0
        || pg_cryptohash_update(
            ctx,
            mock_auth_nonce as *const uint8,
            MOCK_AUTH_NONCE_LEN as usize,
        ) < 0
        || pg_cryptohash_final(
            ctx,
            (&raw mut sha_digest).cast::<uint8>(),
            key_length as usize,
        ) < 0
    {
        pg_cryptohash_free(ctx);
        return null_mut();
    }
    pg_cryptohash_free(ctx);

    (&raw mut sha_digest).cast::<uint8>()
}
