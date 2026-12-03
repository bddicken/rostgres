/*-------------------------------------------------------------------------
 *
 * auth-oauth.rs
 *	  Server-side implementation of the SASL OAUTHBEARER mechanism.
 *
 * See the following RFC for more details:
 * - RFC 7628: https://datatracker.ietf.org/doc/html/rfc7628
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/libpq/auth-oauth.rs
 *
 * Ported from auth-oauth.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{CStr, c_char, c_int, c_uchar, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, transmute};
use core::ptr::null_mut;

use pg_sys::libc::{strchr, strcmp, strlen, strspn, strstr};
use pg_sys::*;

pg_check_decl!(check_oauth_validator(_, _, _));
pg_check_decl!(RegisterOAuthHBAOptions(_, _, _));
pg_check_decl!(valid_oauth_hba_option_name(_));
pg_check_decl!(GetOAuthHBAOption(_, _));

/* GUC */
#[unsafe(no_mangle)]
pub static mut oauth_validator_libraries_string: *mut c_char = null_mut();

/* oauth_validator_libraries_string has the type libpq/oauth.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut *mut c_char; 2] = [
            &raw mut pg_sys::oauth_validator_libraries_string,
            &raw mut oauth_validator_libraries_string,
        ];
    }
};

/*
 * static void oauth_get_mechanisms(Port *port, StringInfo buf);
 * static void *oauth_init(Port *port, const char *selected_mech, const char *shadow_pass);
 * static int	oauth_exchange(void *opaq, const char *input, int inputlen,
 *						   char **output, int *outputlen, const char **logdetail);
 *
 * static void load_validator_library(const char *libname);
 * static void shutdown_validator_library(void *arg);
 * static bool check_validator_hba_options(Port *port, const char **logdetail);
 *
 * Forward declarations, which Rust does not need.
 */

static mut validator_module_state: *mut ValidatorModuleState = null_mut();
static mut ValidatorCallbacks: *const OAuthValidatorCallbacks = core::ptr::null();

static mut ValidatorMemoryContext: MemoryContext = null_mut();
static mut ValidatorOptions: *mut List = null_mut();
static mut ValidatorOptionsChecked: bool = false;

/* Mechanism declaration */
#[unsafe(no_mangle)]
pub static pg_be_oauth_mech: pg_be_sasl_mech = pg_be_sasl_mech {
    get_mechanisms: Some(oauth_get_mechanisms),
    init: Some(oauth_init),
    exchange: Some(oauth_exchange),

    max_message_length: PG_MAX_AUTH_TOKEN_LENGTH,
};

/* pg_be_oauth_mech has the type libpq/oauth.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const pg_be_sasl_mech; 2] = [
            &raw const pg_sys::pg_be_oauth_mech,
            &raw const pg_be_oauth_mech,
        ];
    }
};

/* Valid states for the oauth_exchange() machine. */
type oauth_state = c_uint;
const OAUTH_STATE_INIT: oauth_state = 0;
const OAUTH_STATE_ERROR: oauth_state = 1;
const OAUTH_STATE_ERROR_DISCOVERY: oauth_state = 2;
const OAUTH_STATE_FINISHED: oauth_state = 3;

/* Mechanism callback state. */
#[repr(C)]
struct oauth_ctx {
    state: oauth_state,
    port: *mut Port,
    issuer: *const c_char,
    scope: *const c_char,
}

/* the layout of the C's struct, from sizeof and offsetof on arm64 and x86-64 */
const _: () = {
    assert!(size_of::<oauth_ctx>() == 32);
    assert!(offset_of!(oauth_ctx, state) == 0);
    assert!(offset_of!(oauth_ctx, port) == 8);
    assert!(offset_of!(oauth_ctx, issuer) == 16);
    assert!(offset_of!(oauth_ctx, scope) == 24);
};

/*
 * static char *sanitize_char(char c);
 * static char *parse_kvpairs_for_auth(char **input);
 * static void generate_error_response(struct oauth_ctx *ctx, char **output, int *outputlen);
 * static bool validate(Port *port, const char *auth, const char **logdetail);
 *
 * Forward declarations, which Rust does not need.
 */

/* Constants seen in an OAUTHBEARER client initial response. */
const KVSEP: c_int = 0x01; /* separator byte for key/value pairs */
const AUTH_KEY: &CStr = c"auth"; /* key containing the Authorization header */
const BEARER_SCHEME: &CStr = c"Bearer "; /* required header scheme (case-insensitive!) */

/*
 * Retrieves the OAUTHBEARER mechanism list (currently a single item).
 *
 * For a full description of the API, see libpq/sasl.h.
 */
#[allow(unused_variables)]
unsafe extern "C" fn oauth_get_mechanisms(port: *mut Port, buf: StringInfo) {
    /* Only OAUTHBEARER is supported. */
    appendStringInfoString(buf, OAUTHBEARER_NAME.as_ptr());
    appendStringInfoChar(buf, 0);
}

/*
 * Initializes mechanism state and loads the configured validator module.
 *
 * For a full description of the API, see libpq/sasl.h.
 */
#[allow(unused_variables)]
unsafe extern "C" fn oauth_init(
    port: *mut Port,
    selected_mech: *const c_char,
    shadow_pass: *const c_char,
) -> *mut c_void {
    pg_func!(oauth_init);
    let ctx: *mut oauth_ctx;
    let mut err_msg: *mut c_char = null_mut(); /* uninitialized in the C */

    if strcmp(selected_mech, OAUTHBEARER_NAME.as_ptr()) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("client selected an invalid SASL authentication mechanism")
        );
    }

    /* Save our memory context for later use by client API calls. */
    ValidatorMemoryContext = CurrentMemoryContext;

    ctx = palloc0_object::<oauth_ctx>();

    (*ctx).state = OAUTH_STATE_INIT;
    (*ctx).port = port;

    Assert!(!(*port).hba.is_null());
    (*ctx).issuer = (*(*port).hba).oauth_issuer;
    (*ctx).scope = (*(*port).hba).oauth_scope;

    /*
     * The allowlist is otherwise only enforced when pg_hba.conf is parsed. If
     * a change to oauth_validator_libraries caused the last reload to fail,
     * we're still using the old HBA lines, and their validator may no longer
     * be permitted. Check again before loading it. The details go to the
     * server log only; the client just sees the usual authentication failure.
     */
    if !check_oauth_validator((*port).hba, COMMERROR, &raw mut err_msg) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_AUTHORIZATION_SPECIFICATION),
            errmsg!(
                "OAuth bearer authentication failed for user \"%s\"",
                (*port).user_name
            )
        );
    }

    load_validator_library((*(*port).hba).oauth_validator);

    ctx as *mut c_void
}

/*
 * Implements the OAUTHBEARER SASL exchange (RFC 7628, Sec. 3.2). This pulls
 * apart the client initial response and validates the Bearer token. It also
 * handles the dummy error response for a failed handshake, as described in
 * Sec. 3.2.3.
 *
 * For a full description of the API, see libpq/sasl.h.
 */
unsafe extern "C" fn oauth_exchange(
    opaq: *mut c_void,
    input: *const c_char,
    inputlen: c_int,
    output: *mut *mut c_char,
    outputlen: *mut c_int,
    logdetail: *mut *const c_char,
) -> c_int {
    pg_func!(oauth_exchange);
    let input_copy: *mut c_char;
    let mut p: *mut c_char;
    let cbind_flag: c_char;
    let auth: *mut c_char;
    let status: c_int;

    let ctx: *mut oauth_ctx = opaq as *mut oauth_ctx;

    *output = null_mut();
    *outputlen = -1;

    /*
     * If the client didn't include an "Initial Client Response" in the
     * SASLInitialResponse message, send an empty challenge, to which the
     * client will respond with the same data that usually comes in the
     * Initial Client Response.
     */
    if input.is_null() {
        Assert!((*ctx).state == OAUTH_STATE_INIT);

        *output = pstrdup(c"".as_ptr());
        *outputlen = 0;
        return PG_SASL_EXCHANGE_CONTINUE;
    }

    /*
     * Check that the input length agrees with the string length of the input.
     */
    if inputlen == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("malformed OAUTHBEARER message"),
            errdetail!("The message is empty.")
        );
    }
    /* int against size_t: the int is converted to size_t */
    if inputlen as usize != strlen(input) {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("malformed OAUTHBEARER message"),
            errdetail!("Message length does not match input length.")
        );
    }

    match (*ctx).state {
        OAUTH_STATE_INIT => { /* Handle this case below. */ }

        OAUTH_STATE_ERROR | OAUTH_STATE_ERROR_DISCOVERY => {
            /*
             * Only one response is valid for the client during authentication
             * failure: a single kvsep.
             */
            if inputlen != 1 || *input as c_int != KVSEP {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg!("malformed OAUTHBEARER message"),
                    errdetail!("Client did not send a kvsep response.")
                );
            }

            /*
             * The (failed) handshake is now complete. Don't report discovery
             * requests in the server log unless the log level is high enough.
             */
            if (*ctx).state == OAUTH_STATE_ERROR_DISCOVERY {
                ereport!(DEBUG1, errmsg!("OAuth issuer discovery requested"));

                (*ctx).state = OAUTH_STATE_FINISHED;
                return PG_SASL_EXCHANGE_ABANDONED;
            }

            /* We're not in discovery, so this is just a normal auth failure. */
            (*ctx).state = OAUTH_STATE_FINISHED;
            return PG_SASL_EXCHANGE_FAILURE;
        }

        _ => {
            elog!(ERROR, "invalid OAUTHBEARER exchange state");
            /* return PG_SASL_EXCHANGE_FAILURE; (not reached) */
        }
    }

    /* Handle the client's initial message. */
    input_copy = pstrdup(input);
    p = input_copy;

    /*
     * OAUTHBEARER does not currently define a channel binding (so there is no
     * OAUTHBEARER-PLUS, and we do not accept a 'p' specifier). We accept a
     * 'y' specifier purely for the remote chance that a future specification
     * could define one; then future clients can still interoperate with this
     * server implementation. 'n' is the expected case.
     */
    cbind_flag = *p;
    match cbind_flag as u8 {
        b'p' => {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROTOCOL_VIOLATION),
                errmsg!("malformed OAUTHBEARER message"),
                errdetail!(
                    "The server does not support channel binding for OAuth, but the client message includes channel binding data."
                )
            );
        }

        /* 'y' falls through to 'n' in the C */
        b'y' | b'n' => {
            p = p.offset(1);
            if *p != b',' as c_char {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg!("malformed OAUTHBEARER message"),
                    errdetail!(
                        "Comma expected, but found character \"%s\".",
                        sanitize_char(*p)
                    )
                );
            }
            p = p.offset(1);
        }

        _ => {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROTOCOL_VIOLATION),
                errmsg!("malformed OAUTHBEARER message"),
                errdetail!(
                    "Unexpected channel-binding flag \"%s\".",
                    sanitize_char(cbind_flag)
                )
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
            errmsg!("malformed OAUTHBEARER message"),
            errdetail!(
                "Unexpected attribute \"%s\" in client-first-message.",
                sanitize_char(*p)
            )
        );
    }
    p = p.offset(1);

    /* All remaining fields are separated by the RFC's kvsep (\x01). */
    if *p as c_int != KVSEP {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("malformed OAUTHBEARER message"),
            errdetail!(
                "Key-value separator expected, but found character \"%s\".",
                sanitize_char(*p)
            )
        );
    }
    p = p.offset(1);

    auth = parse_kvpairs_for_auth(&raw mut p);
    if auth.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("malformed OAUTHBEARER message"),
            errdetail!("Message does not contain an auth value.")
        );
    }

    /* We should be at the end of our message. */
    if *p != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("malformed OAUTHBEARER message"),
            errdetail!("Message contains additional data after the final terminator.")
        );
    }

    /*
     * Make sure all custom HBA options are understood by the validator before
     * continuing, since we couldn't check them during server start/reload.
     */
    if !check_validator_hba_options((*ctx).port, logdetail) {
        (*ctx).state = OAUTH_STATE_FINISHED;
        return PG_SASL_EXCHANGE_FAILURE;
    }

    if *auth.offset(0) == 0 {
        /*
         * An empty auth value represents a discovery request; the client
         * expects it to fail.  Skip validation entirely and move directly to
         * the error response.
         */
        generate_error_response(ctx, output, outputlen);

        (*ctx).state = OAUTH_STATE_ERROR_DISCOVERY;
        status = PG_SASL_EXCHANGE_CONTINUE;
    } else if !validate((*ctx).port, auth, logdetail) {
        generate_error_response(ctx, output, outputlen);

        (*ctx).state = OAUTH_STATE_ERROR;
        status = PG_SASL_EXCHANGE_CONTINUE;
    } else {
        (*ctx).state = OAUTH_STATE_FINISHED;
        status = PG_SASL_EXCHANGE_SUCCESS;
    }

    /* Don't let extra copies of the bearer token hang around. */
    /* the int inputlen converted to size_t by the argument passing */
    explicit_bzero(input_copy as *mut c_void, inputlen as usize);

    status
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
 * Performs syntactic validation of a key and value from the initial client
 * response. (Semantic validation of interesting values must be performed
 * later.)
 */
unsafe fn validate_kvpair(key: *const c_char, mut val: *const c_char) {
    pg_func!(validate_kvpair);
    /*-----
     * From Sec 3.1:
     *     key            = 1*(ALPHA)
     */
    /* static const char *key_allowed_set = ...: the string never changes */
    static key_allowed_set: &CStr = c"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";

    let span: usize;

    if *key.offset(0) == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("malformed OAUTHBEARER message"),
            errdetail!("Message contains an empty key name.")
        );
    }

    span = strspn(key, key_allowed_set.as_ptr());
    if *key.add(span) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("malformed OAUTHBEARER message"),
            errdetail!("Message contains an invalid key name.")
        );
    }

    /*-----
     * From Sec 3.1:
     *     value          = *(VCHAR / SP / HTAB / CR / LF )
     *
     * The VCHAR (visible character) class is large; a loop is more
     * straightforward than strspn().
     */
    while *val != 0 {
        /* char promoted to int for each comparison, as in the C */
        if 0x21 <= (*val as c_int) && (*val as c_int) <= 0x7E {
            val = val.offset(1);
            continue; /* VCHAR */
        }

        match *val as u8 {
            b' ' | b'\t' | b'\r' | b'\n' => {
                val = val.offset(1);
                continue; /* SP, HTAB, CR, LF */
            }

            _ => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg!("malformed OAUTHBEARER message"),
                    errdetail!("Message contains an invalid value.")
                );
            }
        }
    }
}

/*
 * Consumes all kvpairs in an OAUTHBEARER exchange message. If the "auth" key is
 * found, its value is returned.
 */
unsafe fn parse_kvpairs_for_auth(input: *mut *mut c_char) -> *mut c_char {
    pg_func!(parse_kvpairs_for_auth);
    let mut pos: *mut c_char = *input;
    let mut auth: *mut c_char = null_mut();

    /*----
     * The relevant ABNF, from Sec. 3.1:
     *
     *     kvsep          = %x01
     *     key            = 1*(ALPHA)
     *     value          = *(VCHAR / SP / HTAB / CR / LF )
     *     kvpair         = key "=" value kvsep
     *   ;;gs2-header     = See RFC 5801
     *     client-resp    = (gs2-header kvsep *kvpair kvsep) / kvsep
     *
     * By the time we reach this code, the gs2-header and initial kvsep have
     * already been validated. We start at the beginning of the first kvpair.
     */

    while *pos != 0 {
        let end: *mut c_char;
        let sep: *mut c_char;
        let key: *mut c_char;
        let value: *mut c_char;

        /*
         * Find the end of this kvpair. Note that input is null-terminated by
         * the SASL code, so the strchr() is bounded.
         */
        end = strchr(pos, KVSEP);
        if end.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROTOCOL_VIOLATION),
                errmsg!("malformed OAUTHBEARER message"),
                errdetail!("Message contains an unterminated key/value pair.")
            );
        }
        *end = 0;

        if pos == end {
            /* Empty kvpair, signifying the end of the list. */
            *input = pos.offset(1);
            return auth;
        }

        /*
         * Find the end of the key name.
         */
        sep = strchr(pos, b'=' as c_int);
        if sep.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROTOCOL_VIOLATION),
                errmsg!("malformed OAUTHBEARER message"),
                errdetail!("Message contains a key without a value.")
            );
        }
        *sep = 0;

        /* Both key and value are now safely terminated. */
        key = pos;
        value = sep.offset(1);
        validate_kvpair(key, value);

        if strcmp(key, AUTH_KEY.as_ptr()) == 0 {
            if !auth.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg!("malformed OAUTHBEARER message"),
                    errdetail!("Message contains multiple auth values.")
                );
            }

            auth = value;
        } else {
            /*
             * The RFC also defines the host and port keys, but they are not
             * required for OAUTHBEARER and we do not use them. Also, per Sec.
             * 3.1, any key/value pairs we don't recognize must be ignored.
             */
        }

        /* Move to the next pair. */
        pos = end.offset(1);
    }

    ereport!(
        ERROR,
        errcode(ERRCODE_PROTOCOL_VIOLATION),
        errmsg!("malformed OAUTHBEARER message"),
        errdetail!("Message did not contain a final terminator.")
    );

    /*
     * pg_unreachable();
     * return NULL;
     *
     * ereport!(ERROR) has type !, which ends the function.
     */
}

/*
 * Builds the JSON response for failed authentication (RFC 7628, Sec. 3.2.2).
 * This contains the required scopes for entry and a pointer to the OAuth/OpenID
 * discovery document, which the client may use to conduct its OAuth flow.
 */
unsafe fn generate_error_response(
    ctx: *mut oauth_ctx,
    output: *mut *mut c_char,
    outputlen: *mut c_int,
) {
    pg_func!(generate_error_response);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let mut issuer = MaybeUninit::<StringInfoData>::uninit();

    /*
     * The admin needs to set an issuer and scope for OAuth to work. There's
     * not really a way to hide this from the user, either, because we can't
     * choose a "default" issuer, so be honest in the failure message. (In
     * practice such configurations are rejected during HBA parsing.)
     */
    if (*ctx).issuer.is_null() || (*ctx).scope.is_null() {
        ereport!(
            FATAL,
            errcode(ERRCODE_INTERNAL_ERROR),
            errmsg!("OAuth is not properly configured for this user"),
            errdetail_log!("The options \"issuer\" and \"scope\" must be set in pg_hba.conf.")
        );
    }

    /*
     * Build a default .well-known URI based on our issuer, unless the HBA has
     * already provided one.
     */
    initStringInfo(issuer.as_mut_ptr());
    appendStringInfoString(issuer.as_mut_ptr(), (*ctx).issuer);
    if strstr((*ctx).issuer, c"/.well-known/".as_ptr()).is_null() {
        appendStringInfoString(
            issuer.as_mut_ptr(),
            c"/.well-known/openid-configuration".as_ptr(),
        );
    }

    initStringInfo(buf.as_mut_ptr());

    /*
     * Escaping the string here is belt-and-suspenders defensive programming
     * since escapable characters aren't valid in either the issuer URI or the
     * scope list, but the HBA doesn't enforce that yet.
     */
    appendStringInfoString(
        buf.as_mut_ptr(),
        c"{ \"status\": \"invalid_token\", ".as_ptr(),
    );

    appendStringInfoString(buf.as_mut_ptr(), c"\"openid-configuration\": ".as_ptr());
    escape_json(buf.as_mut_ptr(), (*issuer.as_ptr()).data);
    pfree((*issuer.as_ptr()).data as *mut c_void);

    appendStringInfoString(buf.as_mut_ptr(), c", \"scope\": ".as_ptr());
    escape_json(buf.as_mut_ptr(), (*ctx).scope);

    appendStringInfoString(buf.as_mut_ptr(), c" }".as_ptr());

    *output = (*buf.as_ptr()).data;
    *outputlen = (*buf.as_ptr()).len;
}

/*-----
 * Validates the provided Authorization header and returns the token from
 * within it. NULL is returned on validation failure.
 *
 * Only Bearer tokens are accepted. The ABNF is defined in RFC 6750, Sec.
 * 2.1:
 *
 *      b64token    = 1*( ALPHA / DIGIT /
 *                        "-" / "." / "_" / "~" / "+" / "/" ) *"="
 *      credentials = "Bearer" 1*SP b64token
 *
 * The "credentials" construction is what we receive in our auth value.
 *
 * Since that spec is subordinate to HTTP (i.e. the HTTP Authorization
 * header format; RFC 9110 Sec. 11), the "Bearer" scheme string must be
 * compared case-insensitively. (This is not mentioned in RFC 6750, but the
 * OAUTHBEARER spec points it out: RFC 7628 Sec. 4.)
 *
 * Invalid formats are technically a protocol violation, but we shouldn't
 * reflect any information about the sensitive Bearer token back to the
 * client; log at COMMERROR instead.
 */
unsafe fn validate_token_format(header: *const c_char) -> *const c_char {
    pg_func!(validate_token_format);
    let mut span: usize;
    let mut token: *const c_char;
    /* static const char *const b64token_allowed_set = ... */
    static b64token_allowed_set: &CStr =
        c"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-._~+/";

    /* Missing auth headers should be handled by the caller. */
    Assert!(!header.is_null());
    /* Empty auth (discovery) should be handled before calling validate(). */
    Assert!(*header.offset(0) != 0);

    if pg_strncasecmp(
        header,
        BEARER_SCHEME.as_ptr(),
        strlen(BEARER_SCHEME.as_ptr()),
    ) != 0
    {
        ereport!(
            COMMERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("malformed OAuth bearer token"),
            errdetail_log!("Client response indicated a non-Bearer authentication scheme.")
        );
        return core::ptr::null();
    }

    /* Pull the bearer token out of the auth value. */
    token = header.add(strlen(BEARER_SCHEME.as_ptr()));

    /* Swallow any additional spaces. */
    while *token == b' ' as c_char {
        token = token.offset(1);
    }

    /* Tokens must not be empty. */
    if *token == 0 {
        ereport!(
            COMMERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("malformed OAuth bearer token"),
            errdetail_log!("Bearer token is empty.")
        );
        return core::ptr::null();
    }

    /*
     * Make sure the token contains only allowed characters. Tokens may end
     * with any number of '=' characters.
     */
    span = strspn(token, b64token_allowed_set.as_ptr());
    /* span stays within the NUL-terminated token */
    while *token.add(span) == b'=' as c_char {
        span += 1;
    }

    if *token.add(span) != 0 {
        /*
         * This error message could be more helpful by printing the
         * problematic character(s), but that'd be a bit like printing a piece
         * of someone's password into the logs.
         */
        ereport!(
            COMMERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("malformed OAuth bearer token"),
            errdetail_log!("Bearer token is not in the correct format.")
        );
        return core::ptr::null();
    }

    token
}

/*
 * Checks that the "auth" kvpair in the client response contains a syntactically
 * valid Bearer token, then passes it along to the loaded validator module for
 * authorization. Returns true if validation succeeds.
 */
unsafe fn validate(port: *mut Port, auth: *const c_char, logdetail: *mut *const c_char) -> bool {
    pg_func!(validate);
    let map_status: c_int;
    let ret: *mut ValidatorModuleResult;
    let token: *const c_char;
    let status: bool;

    /* Ensure that we have a correct token to validate */
    token = validate_token_format(auth);
    if token.is_null() {
        return false;
    }

    /*
     * Ensure that we have a validation library loaded, this should always be
     * the case and an error here is indicative of a bug.
     */
    if ValidatorCallbacks.is_null() || (*ValidatorCallbacks).validate_cb.is_none() {
        ereport!(
            FATAL,
            errcode(ERRCODE_INTERNAL_ERROR),
            errmsg!("validation of OAuth token requested without a validator loaded")
        );
    }

    /* Call the validation function from the validator module */
    ret = palloc0_object::<ValidatorModuleResult>();
    if !(*ValidatorCallbacks).validate_cb.unwrap_unchecked()(
        validator_module_state,
        token,
        (*port).user_name,
        ret,
    ) {
        ereport!(
            WARNING,
            errcode(ERRCODE_INTERNAL_ERROR),
            errmsg!("internal error in OAuth validator module"),
            if !(*ret).error_detail.is_null() {
                errdetail_log!("%s", (*ret).error_detail)
            } else {
                0
            }
        );

        *logdetail = (*ret).error_detail;
        return false;
    }

    /* goto cleanup is a break out of this block */
    'cleanup: {
        /*
         * Log any authentication results even if the token isn't authorized; it
         * might be useful for auditing or troubleshooting.
         */
        if !(*ret).authn_id.is_null() {
            set_authn_id(port, (*ret).authn_id);
        }

        if !(*ret).authorized {
            if !(*ret).error_detail.is_null() {
                *logdetail = (*ret).error_detail;
            } else {
                *logdetail = gettext(c"Validator failed to authorize the provided token.".as_ptr());
            }

            status = false;
            break 'cleanup;
        }

        if (*(*port).hba).oauth_skip_usermap {
            /*
             * If the validator is our authorization authority, we're done.
             * Authentication may or may not have been performed depending on the
             * validator implementation; all that matters is that the validator
             * says the user can log in with the target role.
             */
            status = true;
            break 'cleanup;
        }

        /* Make sure the validator authenticated the user. */
        if (*ret).authn_id.is_null() || *(*ret).authn_id.offset(0) == 0 {
            *logdetail = gettext(c"Validator provided no identity.".as_ptr());

            status = false;
            break 'cleanup;
        }

        /* Finally, check the user map. */
        map_status = check_usermap(
            (*(*port).hba).usermap,
            (*port).user_name,
            MyClientConnectionInfo.authn_id,
            false,
        );
        status = map_status == STATUS_OK;
    }

    /* cleanup: */

    /*
     * Clear and free the validation result from the validator module once
     * we're done with it.
     */
    if !(*ret).authn_id.is_null() {
        pfree((*ret).authn_id as *mut c_void);
    }
    pfree(ret as *mut c_void);

    status
}

/*
 * load_validator_library
 *
 * Load the configured validator library in order to perform token validation.
 * There is no built-in fallback since validation is implementation specific. If
 * no validator library is configured, or if it fails to load, then error out
 * since token validation won't be possible.
 */
unsafe fn load_validator_library(libname: *const c_char) {
    pg_func!(load_validator_library);
    let validator_init: OAuthValidatorModuleInit;
    let mcb: *mut MemoryContextCallback;

    /*
     * The presence, and validity, of libname has already been established by
     * check_oauth_validator so we don't need to perform more than Assert
     * level checking here.
     */
    Assert!(!libname.is_null() && *libname != 0);

    /* (OAuthValidatorModuleInit) load_external_function(...) */
    validator_init = transmute::<*mut c_void, OAuthValidatorModuleInit>(load_external_function(
        libname,
        c"_PG_oauth_validator_module_init".as_ptr(),
        false,
        null_mut(),
    ));

    /*
     * The validator init function is required since it will set the callbacks
     * for the validator library.
     */
    if validator_init.is_none() {
        ereport!(
            ERROR,
            errmsg!(
                "OAuth validator module \"%s\" must define the symbol \"%s\"",
                libname,
                c"_PG_oauth_validator_module_init".as_ptr()
            )
        );
    }

    ValidatorCallbacks = validator_init.unwrap_unchecked()();
    Assert!(!ValidatorCallbacks.is_null());

    /*
     * Check the magic number, to protect against break-glass scenarios where
     * the ABI must change within a major version. load_external_function()
     * already checks for compatibility across major versions.
     */
    /* the int constant converted to uint32 for the comparison */
    if (*ValidatorCallbacks).magic != PG_OAUTH_VALIDATOR_MAGIC as uint32 {
        ereport!(
            ERROR,
            errmsg!(
                "OAuth validator module \"%s\": magic number mismatch",
                libname
            ),
            errdetail!(
                "Server has magic number 0x%08X, module has 0x%08X.",
                PG_OAUTH_VALIDATOR_MAGIC as c_uint,
                (*ValidatorCallbacks).magic
            )
        );
    }

    /*
     * Make sure all required callbacks are present in the ValidatorCallbacks
     * structure. Right now only the validation callback is required.
     */
    if (*ValidatorCallbacks).validate_cb.is_none() {
        ereport!(
            ERROR,
            errmsg!(
                "OAuth validator module \"%s\" must provide a \"%s\" callback",
                libname,
                c"validate_cb".as_ptr()
            )
        );
    }

    /* Allocate memory for validator library private state data */
    validator_module_state = palloc0_object::<ValidatorModuleState>();
    (*validator_module_state).sversion = PG_VERSION_NUM;

    if (*ValidatorCallbacks).startup_cb.is_some() {
        (*ValidatorCallbacks).startup_cb.unwrap_unchecked()(validator_module_state);
    }

    /* Shut down the library before cleaning up its state. */
    mcb = palloc0_object::<MemoryContextCallback>();
    (*mcb).func = Some(shutdown_validator_library);

    MemoryContextRegisterResetCallback(CurrentMemoryContext, mcb);
}

/*
 * Call the validator module's shutdown callback, if one is provided. This is
 * invoked during memory context reset.
 */
#[allow(unused_variables)]
unsafe extern "C" fn shutdown_validator_library(arg: *mut c_void) {
    if (*ValidatorCallbacks).shutdown_cb.is_some() {
        (*ValidatorCallbacks).shutdown_cb.unwrap_unchecked()(validator_module_state);
    }

    /* The backing memory for this is about to disappear. */
    ValidatorOptions = NIL;
}

/*
 * Ensure an OAuth validator named in the HBA is permitted by the configuration.
 *
 * If the validator is currently unset and exactly one library is declared in
 * oauth_validator_libraries, then that library will be used as the validator.
 * Otherwise the name must be present in the list of oauth_validator_libraries.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_oauth_validator(
    hbaline: *mut HbaLine,
    elevel: c_int,
    err_msg: *mut *mut c_char,
) -> bool {
    pg_func!(check_oauth_validator);
    let line_num: c_int = (*hbaline).linenumber;
    let file_name: *const c_char = (*hbaline).sourcefile;
    let rawstring: *mut c_char;
    let mut elemlist: *mut List = NIL;

    *err_msg = null_mut();

    /* SplitDirectoriesString needs a modifiable copy */
    Assert!(!oauth_validator_libraries_string.is_null());
    rawstring = pstrdup(oauth_validator_libraries_string);

    /* goto done is a break out of this block */
    'done: {
        if !SplitDirectoriesString(rawstring, b',' as c_char, &raw mut elemlist) {
            /* syntax error in list */
            ereport!(
                elevel,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!(
                    "invalid list syntax in parameter \"%s\"",
                    c"oauth_validator_libraries".as_ptr()
                )
            );
            *err_msg = psprintf!(
                "invalid list syntax in parameter \"%s\"",
                c"oauth_validator_libraries".as_ptr()
            );
            break 'done;
        }

        if elemlist == NIL {
            ereport!(
                elevel,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!(
                    "parameter \"%s\" must be set for authentication method \"%s\"",
                    c"oauth_validator_libraries".as_ptr(),
                    c"oauth".as_ptr()
                ),
                errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
            );
            *err_msg = psprintf!(
                "parameter \"%s\" must be set for authentication method \"%s\"",
                c"oauth_validator_libraries".as_ptr(),
                c"oauth".as_ptr()
            );
            break 'done;
        }

        foreach_ptr!(c_char, allowed, allowed__state, elemlist, {
            if *allowed.offset(0) == 0 {
                ereport!(
                    elevel,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!(
                        "invalid list syntax in parameter \"%s\"",
                        c"oauth_validator_libraries".as_ptr()
                    ),
                    errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
                );
                *err_msg = psprintf!(
                    "invalid list syntax in parameter \"%s\"",
                    c"oauth_validator_libraries".as_ptr()
                );
                break 'done;
            }
        });

        if (*hbaline).oauth_validator.is_null() {
            if (*elemlist).length == 1 {
                (*hbaline).oauth_validator = pstrdup(*linitial(elemlist) as *const c_char);
                break 'done;
            }

            ereport!(
                elevel,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!(
                    "authentication method \"oauth\" requires option \"validator\" to be set when \"%s\" contains multiple options",
                    c"oauth_validator_libraries".as_ptr()
                ),
                errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
            );
            *err_msg = psprintf!(
                "authentication method \"oauth\" requires option \"validator\" to be set when \"%s\" contains multiple options",
                c"oauth_validator_libraries".as_ptr()
            );
            break 'done;
        }

        foreach_ptr!(c_char, allowed, allowed__state, elemlist, {
            if strcmp(allowed, (*hbaline).oauth_validator) == 0 {
                break 'done;
            }
        });

        ereport!(
            elevel,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "validator \"%s\" is not permitted by \"%s\"",
                (*hbaline).oauth_validator,
                c"oauth_validator_libraries".as_ptr()
            ),
            errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
        );
        *err_msg = psprintf!(
            "validator \"%s\" is not permitted by \"%s\"",
            (*hbaline).oauth_validator,
            c"oauth_validator_libraries".as_ptr()
        );
    }

    /* done: */
    list_free_deep(elemlist);
    pfree(rawstring as *mut c_void);

    (*err_msg).is_null()
}

/*
 * Client APIs for validator implementations
 *
 * Since we're currently not threaded, we only allow one validator in the
 * process at a time. So we can make use of globals for now instead of looking
 * up information using the state pointer. We probably shouldn't assume that the
 * module hasn't temporarily changed memory contexts on us, though; functions
 * here should defensively use an appropriate context when making global
 * allocations.
 */

/*
 * Adds to the list of allowed validator.* HBA options. Used during the
 * startup_cb.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RegisterOAuthHBAOptions(
    state: *mut ValidatorModuleState,
    num: c_int,
    opts: *mut *const c_char,
) {
    pg_func!(RegisterOAuthHBAOptions);
    let oldcontext: MemoryContext;

    if state.is_null() {
        Assert!(false);
        return;
    }

    oldcontext = MemoryContextSwitchTo(ValidatorMemoryContext);

    let mut i: c_int = 0;
    while i < num {
        if !valid_oauth_hba_option_name(*opts.offset(i as isize)) {
            /*
             * The user can't set this option in the HBA, so GetOAuthHBAOption
             * would always return NULL.
             */
            ereport!(
                WARNING,
                errmsg!(
                    "HBA option name \"%s\" is invalid and will be ignored",
                    *opts.offset(i as isize)
                ),
                /* translator: the second %s is a function name */
                errcontext!(
                    "validator module \"%s\", in call to %s",
                    (*(*MyProcPort).hba).oauth_validator,
                    c"RegisterOAuthHBAOptions".as_ptr()
                )
            );
            i += 1;
            continue;
        }

        ValidatorOptions = lappend(
            ValidatorOptions,
            pstrdup(*opts.offset(i as isize)) as *mut c_void,
        );
        i += 1;
    }

    MemoryContextSwitchTo(oldcontext);

    /*
     * Wait to validate the HBA against the registered options until later
     * (see check_validator_hba_options()).
     *
     * Delaying allows the validator to make multiple registration calls, to
     * append to the list; it lets us make the check in a place where we can
     * report the error without leaking details to the client; and it avoids
     * exporting the order of operations between HBA matching and the
     * startup_cb call as an API guarantee. (The last issue may become
     * relevant with a threaded model.)
     */
}

/*
 * Restrict the names available to custom HBA options, so that we don't
 * accidentally prevent future syntax extensions to HBA files.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn valid_oauth_hba_option_name(name: *const c_char) -> bool {
    /*
     * This list is not incredibly principled, since the goal is just to bound
     * compatibility guarantees for our HBA parser. Alphanumerics seem
     * obviously fine, and it's difficult to argue against the punctuation
     * that's already included in some HBA option names and identifiers.
     */
    /* static const char *name_allowed_set = ...: the string never changes */
    static name_allowed_set: &CStr =
        c"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_-";

    let span: usize;

    if *name.offset(0) == 0 {
        return false;
    }

    span = strspn(name, name_allowed_set.as_ptr());
    *name.add(span) == 0
}

/*
 * Verifies that all validator.* HBA options specified by the user were actually
 * registered by the validator library in use.
 */
unsafe fn check_validator_hba_options(port: *mut Port, logdetail: *mut *const c_char) -> bool {
    pg_func!(check_validator_hba_options);
    let hba: *mut HbaLine = (*port).hba;

    foreach_ptr!(c_char, key, key__state, (*hba).oauth_opt_keys, {
        let mut found: bool = false;

        /* O(n^2) shouldn't be a problem here in practice. */
        foreach_ptr!(c_char, optname, optname__state, ValidatorOptions, {
            if strcmp(key, optname) == 0 {
                found = true;
                break;
            }
        });

        if !found {
            /*
             * Unknown option name. Mirror the error messages in hba.c here,
             * keeping in mind that the original "validator." prefix was
             * stripped from the key during parsing.
             *
             * Since this is affecting live connections, which is unusual for
             * HBA, be noisy with a WARNING. (Warnings aren't sent to clients
             * prior to successful authentication, so this won't disclose the
             * server config.) It'll duplicate some of the information in the
             * logdetail, but that should make it hard to miss the connection
             * between the two.
             */
            let name: *mut c_char = psprintf!("validator.%s", key);

            *logdetail = psprintf!(_("unrecognized authentication option name: \"%s\""), name);
            ereport!(
                WARNING,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!("unrecognized authentication option name: \"%s\"", name),
                /* translator: the first %s is the name of the module */
                errdetail!(
                    "The installed validator module (\"%s\") did not define an option named \"%s\".",
                    (*hba).oauth_validator,
                    key
                ),
                errhint!(
                    "All OAuth connections matching this line will fail. Correct the option and reload the server configuration."
                ),
                errcontext!(
                    "line %d of configuration file \"%s\"",
                    (*hba).linenumber,
                    (*hba).sourcefile
                )
            );

            return false;
        }
    });

    ValidatorOptionsChecked = true; /* unfetter GetOAuthHBAOption() */
    true
}

/*
 * Retrieves the setting for a validator.* HBA option, or NULL if not found.
 * This may only be used during the validate_cb and shutdown_cb.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetOAuthHBAOption(
    state: *const ValidatorModuleState,
    optname: *const c_char,
) -> *const c_char {
    let hba: *mut HbaLine = (*MyProcPort).hba;
    let mut lc_k: *mut ListCell;
    let mut lc_v: *mut ListCell;
    let mut ret: *const c_char = core::ptr::null();

    if !ValidatorOptionsChecked {
        /*
         * Prevent the startup_cb from retrieving HBA options that it has just
         * registered. This probably seems strange -- why refuse to hand out
         * information we already know? -- but this lets us reserve the
         * ability to perform the startup_cb call earlier, before we know
         * which HBA line is matched by a connection, without breaking this
         * API.
         */
        return core::ptr::null();
    }

    if state.is_null() || hba.is_null() {
        Assert!(false);
        return core::ptr::null();
    }

    Assert!(list_length((*hba).oauth_opt_keys) == list_length((*hba).oauth_opt_vals));

    forboth!(lc_k, (*hba).oauth_opt_keys, lc_v, (*hba).oauth_opt_vals, {
        let key: *const c_char = *lfirst(lc_k) as *const c_char;
        let val: *const c_char = *lfirst(lc_v) as *const c_char;

        if strcmp(key, optname) == 0 {
            /*
             * Don't return yet -- when regular HBA options are specified more
             * than once, the last one wins. Do the same for these options.
             */
            ret = val;
        }
    });

    ret
}
