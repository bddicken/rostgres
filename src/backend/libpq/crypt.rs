/*-------------------------------------------------------------------------
 *
 * crypt.rs
 *	  Functions for dealing with encrypted passwords stored in
 *	  pg_authid.rolpassword.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/libpq/crypt.rs
 *
 * Ported from crypt.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_ulong};
use core::ptr::null_mut;

use pg_sys::libc::{strlen, strncmp, strspn};
use pg_sys::*;

pg_check_decl!(get_role_password(_, _));
pg_check_decl!(get_password_type(_));
pg_check_decl!(encrypt_password(_, _, _));
pg_check_decl!(md5_crypt_verify(_, _, _, _, _, _));
pg_check_decl!(plain_crypt_verify(_, _, _, _));

/* Threshold for password expiration warnings. */
#[unsafe(no_mangle)]
pub static mut password_expiration_warning_threshold: c_int = 604800;

/* Enables deprecation warnings for MD5 passwords. */
#[unsafe(no_mangle)]
pub static mut md5_password_warnings: bool = true;

/*
 * Fetch stored password for a user, for authentication.
 *
 * On error, returns NULL, and stores a palloc'd string describing the reason,
 * for the postmaster log, in *logdetail.  The error reason should *not* be
 * sent to the client, to avoid giving away user information!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_role_password(
    role: *const c_char,
    logdetail: *mut *const c_char,
) -> *mut c_char {
    let mut vuntil: TimestampTz = 0;
    let roleTup: HeapTuple;
    let mut datum: Datum;
    let mut isnull: bool = false;
    let shadow_pass: *mut c_char;

    /* Get role info from pg_authid */
    roleTup = SearchSysCache1(AUTHNAME, PointerGetDatum(role));
    if !HeapTupleIsValid(roleTup) {
        *logdetail = psprintf!(_("Role \"%s\" does not exist."), role);
        return null_mut(); /* no such user */
    }

    datum = SysCacheGetAttr(
        AUTHNAME,
        roleTup,
        Anum_pg_authid_rolpassword as AttrNumber,
        &raw mut isnull,
    );
    if isnull {
        ReleaseSysCache(roleTup);
        *logdetail = psprintf!(_("User \"%s\" has no password assigned."), role);
        return null_mut(); /* user has no password */
    }
    shadow_pass = TextDatumGetCString(datum);

    datum = SysCacheGetAttr(
        AUTHNAME,
        roleTup,
        Anum_pg_authid_rolvaliduntil as AttrNumber,
        &raw mut isnull,
    );
    if !isnull {
        vuntil = DatumGetTimestampTz(datum);
    }

    ReleaseSysCache(roleTup);

    /*
     * Password OK, but check to be sure we are not past rolvaliduntil or
     * password_expiration_warning_threshold.
     */
    if !isnull {
        let now: TimestampTz = GetCurrentTimestamp();
        let expire_time: uint64 = TimestampDifferenceMicroseconds(now, vuntil);

        /*
         * If we're past rolvaliduntil, the connection attempt should fail, so
         * update logdetail and return NULL.
         */
        if vuntil < now {
            *logdetail = psprintf!(_("User \"%s\" has an expired password."), role);
            return null_mut();
        }

        /*
         * If we're past the warning threshold, the connection attempt should
         * succeed, but we still want to emit a warning.  To do so, we queue
         * the warning message using StoreConnectionWarning() so that it will
         * be emitted at the end of InitPostgres(), and we return normally.
         *
         * (uint64 / int64 and the comparison with an int are computed in
         * uint64.)
         */
        if expire_time / (USECS_PER_SEC as uint64)
            < (password_expiration_warning_threshold as uint64)
        {
            let oldcontext: MemoryContext;
            /* "days" in the C: a let binding cannot shadow the static */
            let days_: c_int;
            let hours: c_int;
            let minutes: c_int;
            let warning: *mut c_char;
            let detail: *mut c_char;

            oldcontext = MemoryContextSwitchTo(TopMemoryContext);

            /* uint64 results converted to int */
            days_ = (expire_time / USECS_PER_DAY as uint64) as c_int;
            hours = ((expire_time % USECS_PER_DAY as uint64) / USECS_PER_HOUR as uint64) as c_int;
            minutes =
                ((expire_time % USECS_PER_HOUR as uint64) / USECS_PER_MINUTE as uint64) as c_int;

            warning = pstrdup(gettext(c"role password will expire soon".as_ptr()));

            if days_ > 0 {
                detail = psprintf!(
                    ngettext(
                        "The password for role \"%s\" will expire in %d day.",
                        "The password for role \"%s\" will expire in %d days.",
                        days_ as c_ulong
                    ),
                    role,
                    days_
                );
            } else if hours > 0 {
                detail = psprintf!(
                    ngettext(
                        "The password for role \"%s\" will expire in %d hour.",
                        "The password for role \"%s\" will expire in %d hours.",
                        hours as c_ulong
                    ),
                    role,
                    hours
                );
            } else if minutes > 0 {
                detail = psprintf!(
                    ngettext(
                        "The password for role \"%s\" will expire in %d minute.",
                        "The password for role \"%s\" will expire in %d minutes.",
                        minutes as c_ulong
                    ),
                    role,
                    minutes
                );
            } else {
                detail = psprintf!(
                    _("The password for role \"%s\" will expire in less than 1 minute."),
                    role
                );
            }

            StoreConnectionWarning(warning, detail, None);

            MemoryContextSwitchTo(oldcontext);
        }
    }

    shadow_pass
}

/*
 * What kind of a password type is 'shadow_pass'?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_password_type(shadow_pass: *const c_char) -> PasswordType {
    let mut encoded_salt: *mut c_char = null_mut();
    let mut iterations: c_int = 0;
    let mut key_length: c_int = 0;
    let mut hash_type: pg_cryptohash_type = 0;
    let mut stored_key: [uint8; SCRAM_MAX_KEY_LEN as usize] = [0; SCRAM_MAX_KEY_LEN as usize];
    let mut server_key: [uint8; SCRAM_MAX_KEY_LEN as usize] = [0; SCRAM_MAX_KEY_LEN as usize];

    /* strlen() and strspn() give size_t; the int constants are converted */
    if strncmp(shadow_pass, c"md5".as_ptr(), 3) == 0
        && strlen(shadow_pass) == MD5_PASSWD_LEN as usize
        && strspn(shadow_pass.add(3), MD5_PASSWD_CHARSET.as_ptr()) == (MD5_PASSWD_LEN - 3) as usize
    {
        return PASSWORD_TYPE_MD5;
    }
    if parse_scram_secret(
        shadow_pass,
        &raw mut iterations,
        &raw mut hash_type,
        &raw mut key_length,
        &raw mut encoded_salt,
        stored_key.as_mut_ptr(),
        server_key.as_mut_ptr(),
    ) {
        return PASSWORD_TYPE_SCRAM_SHA_256;
    }
    PASSWORD_TYPE_PLAINTEXT
}

/*
 * Given a user-supplied password, convert it into a secret of
 * 'target_type' kind.
 *
 * If the password is already in encrypted form, we cannot reverse the
 * hash, so it is stored as it is regardless of the requested type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn encrypt_password(
    target_type: PasswordType,
    role: *const c_char,
    password: *const c_char,
) -> *mut c_char {
    pg_func!(encrypt_password);
    let guessed_type: PasswordType = get_password_type(password);
    let mut encrypted_password: *mut c_char = null_mut();
    let mut errstr: *const c_char = core::ptr::null();

    if guessed_type != PASSWORD_TYPE_PLAINTEXT {
        /*
         * Cannot convert an already-encrypted password from one format to
         * another, so return it as it is.
         */
        encrypted_password = pstrdup(password);
    } else {
        match target_type {
            PASSWORD_TYPE_MD5 => {
                encrypted_password = palloc((MD5_PASSWD_LEN + 1) as Size) as *mut c_char;

                if !pg_md5_encrypt(
                    password,
                    role as *const uint8,
                    strlen(role),
                    encrypted_password,
                    &raw mut errstr,
                ) {
                    elog!(ERROR, "password encryption failed: %s", errstr);
                }
            }

            PASSWORD_TYPE_SCRAM_SHA_256 => {
                encrypted_password = pg_be_scram_build_secret(password);
            }

            PASSWORD_TYPE_PLAINTEXT => {
                elog!(ERROR, "cannot encrypt password with 'plaintext'");
            }
            _ => {}
        }
    }

    Assert!(!encrypted_password.is_null());

    /*
     * Valid password hashes may be very long, but we don't want to store
     * anything that might need out-of-line storage, since de-TOASTing won't
     * work during authentication because we haven't selected a database yet
     * and cannot read pg_class. 512 bytes should be more than enough for all
     * practical use, so fail for anything longer.
     */
    if !encrypted_password.is_null() /* keep compiler quiet */
        && strlen(encrypted_password) > MAX_ENCRYPTED_PASSWORD_LEN as usize
    {
        /*
         * We don't expect any of our own hashing routines to produce hashes
         * that are too long.
         */
        Assert!(guessed_type != PASSWORD_TYPE_PLAINTEXT);

        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("encrypted password is too long"),
            errdetail!(
                "Encrypted passwords must be no longer than %d bytes.",
                MAX_ENCRYPTED_PASSWORD_LEN
            )
        );
    }

    if md5_password_warnings && get_password_type(encrypted_password) == PASSWORD_TYPE_MD5 {
        ereport!(
            WARNING,
            errcode(ERRCODE_WARNING_DEPRECATED_FEATURE),
            errmsg!("setting an MD5-encrypted password"),
            errdetail!(
                "MD5 password support is deprecated and will be removed in a future release of PostgreSQL."
            ),
            errhint!(
                "Refer to the PostgreSQL documentation for details about migrating to another password type."
            )
        );
    }

    encrypted_password
}

/*
 * Check MD5 authentication response, and return STATUS_OK or STATUS_ERROR.
 *
 * 'shadow_pass' is the user's correct password or password hash, as stored
 * in pg_authid.rolpassword.
 * 'client_pass' is the response given by the remote user to the MD5 challenge.
 * 'md5_salt' is the salt used in the MD5 authentication challenge.
 *
 * In the error case, save a string at *logdetail that will be sent to the
 * postmaster log (but not the client).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn md5_crypt_verify(
    role: *const c_char,
    shadow_pass: *const c_char,
    client_pass: *const c_char,
    md5_salt: *const uint8,
    md5_salt_len: c_int,
    logdetail: *mut *const c_char,
) -> c_int {
    let retval: c_int;
    /* uninitialized in the C */
    let mut crypt_pwd: [c_char; (MD5_PASSWD_LEN + 1) as usize] = [0; (MD5_PASSWD_LEN + 1) as usize];
    let mut errstr: *const c_char = core::ptr::null();

    Assert!(md5_salt_len > 0);

    if get_password_type(shadow_pass) != PASSWORD_TYPE_MD5 {
        /* incompatible password hash format. */
        *logdetail = psprintf!(
            _("User \"%s\" has a password that cannot be used with MD5 authentication."),
            role
        );
        return STATUS_ERROR;
    }

    /*
     * Compute the correct answer for the MD5 challenge.
     */
    /* stored password already encrypted, only do salt */
    if !pg_md5_encrypt(
        shadow_pass.add(strlen(c"md5".as_ptr())),
        md5_salt,
        md5_salt_len as usize,
        crypt_pwd.as_mut_ptr(),
        &raw mut errstr,
    ) {
        *logdetail = errstr;
        return STATUS_ERROR;
    }

    if strlen(client_pass) == strlen(crypt_pwd.as_ptr())
        && timingsafe_bcmp(
            client_pass.cast(),
            crypt_pwd.as_ptr().cast(),
            strlen(crypt_pwd.as_ptr()),
        ) == 0
    {
        retval = STATUS_OK;
    } else {
        *logdetail = psprintf!(_("Password does not match for user \"%s\"."), role);
        retval = STATUS_ERROR;
    }

    retval
}

/*
 * Check given password for given user, and return STATUS_OK or STATUS_ERROR.
 *
 * 'shadow_pass' is the user's correct password hash, as stored in
 * pg_authid.rolpassword.
 * 'client_pass' is the password given by the remote user.
 *
 * In the error case, store a string at *logdetail that will be sent to the
 * postmaster log (but not the client).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plain_crypt_verify(
    role: *const c_char,
    shadow_pass: *const c_char,
    client_pass: *const c_char,
    logdetail: *mut *const c_char,
) -> c_int {
    /* uninitialized in the C */
    let mut crypt_client_pass: [c_char; (MD5_PASSWD_LEN + 1) as usize] =
        [0; (MD5_PASSWD_LEN + 1) as usize];
    let mut errstr: *const c_char = core::ptr::null();

    /*
     * Client sent password in plaintext.  If we have an MD5 hash stored, hash
     * the password the client sent, and compare the hashes.  Otherwise
     * compare the plaintext passwords directly.
     */
    match get_password_type(shadow_pass) {
        PASSWORD_TYPE_SCRAM_SHA_256 => {
            if scram_verify_plain_password(role, client_pass, shadow_pass) {
                return STATUS_OK;
            } else {
                *logdetail = psprintf!(_("Password does not match for user \"%s\"."), role);
                return STATUS_ERROR;
            }
        }

        PASSWORD_TYPE_MD5 => {
            if !pg_md5_encrypt(
                client_pass,
                role as *const uint8,
                strlen(role),
                crypt_client_pass.as_mut_ptr(),
                &raw mut errstr,
            ) {
                *logdetail = errstr;
                return STATUS_ERROR;
            }
            if strlen(crypt_client_pass.as_ptr()) == strlen(shadow_pass)
                && timingsafe_bcmp(
                    crypt_client_pass.as_ptr().cast(),
                    shadow_pass.cast(),
                    strlen(shadow_pass),
                ) == 0
            {
                return STATUS_OK;
            } else {
                *logdetail = psprintf!(_("Password does not match for user \"%s\"."), role);
                return STATUS_ERROR;
            }
        }

        PASSWORD_TYPE_PLAINTEXT => {
            /*
             * We never store passwords in plaintext, so this shouldn't
             * happen.
             */
        }
        _ => {}
    }

    /*
     * This shouldn't happen.  Plain "password" authentication is possible
     * with any kind of stored password hash.
     */
    *logdetail = psprintf!(
        _("Password of user \"%s\" is in unrecognized format."),
        role
    );
    STATUS_ERROR
}
