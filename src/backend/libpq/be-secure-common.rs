/*-------------------------------------------------------------------------
 *
 * be-secure-common.rs
 *
 * common implementation-independent SSL support code
 *
 * While be-secure.c contains the interfaces that the rest of the
 * communications code calls, this file contains support routines that are
 * used by the library-specific implementations such as be-secure-openssl.c.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/libpq/be-secure-common.rs
 *
 * Ported from be-secure-common.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{ENOENT, S_ISREG, errno, strcmp};
use pg_sys::*;

pg_check_decl!(run_ssl_passphrase_command(_, _, _, _, _));
pg_check_decl!(check_ssl_key_file_permissions(_, _));
pg_check_decl!(load_hosts(_, _));

/*
 * Run ssl_passphrase_command
 *
 * prompt will be substituted for %p.  is_server_start determines the loglevel
 * of error messages from executing the command, the loglevel for failures in
 * param substitution will be ERROR regardless of is_server_start.  The actual
 * command used depends on the configuration for the current host.
 *
 * The result will be put in buffer buf, which is of size size.  The return
 * value is the length of the actual result.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn run_ssl_passphrase_command(
    cmd: *const c_char,
    prompt: *const c_char,
    is_server_start: bool,
    buf: *mut c_char,
    size: c_int,
) -> c_int {
    pg_func!(run_ssl_passphrase_command);
    let loglevel: c_int = if is_server_start { ERROR } else { LOG };
    let command: *mut c_char;
    let fh: *mut FILE;
    let pclose_rc: c_int;
    let mut len: usize = 0;

    Assert!(!prompt.is_null());
    Assert!(size > 0);
    *buf.offset(0) = b'\0' as c_char;

    command = replace_percent_placeholders(
        cmd,
        c"ssl_passphrase_command".as_ptr(),
        c"p".as_ptr(),
        prompt,
    );

    'error: {
        fh = OpenPipeStream(command, c"r".as_ptr());
        if fh.is_null() {
            ereport!(
                loglevel,
                errcode_for_file_access(),
                errmsg!("could not execute command \"%s\": %m", command)
            );
            break 'error;
        }

        if fgets(buf, size, fh).is_null() {
            if ferror(fh) != 0 {
                /* int converted to size_t */
                explicit_bzero(buf as *mut c_void, size as usize);
                ereport!(
                    loglevel,
                    errcode_for_file_access(),
                    errmsg!("could not read from command \"%s\": %m", command)
                );
                break 'error;
            }
        }

        pclose_rc = ClosePipeStream(fh);
        if pclose_rc == -1 {
            explicit_bzero(buf as *mut c_void, size as usize);
            ereport!(
                loglevel,
                errcode_for_file_access(),
                errmsg!("could not close pipe to external command: %m")
            );
            break 'error;
        } else if pclose_rc != 0 {
            let reason: *mut c_char;

            explicit_bzero(buf as *mut c_void, size as usize);
            reason = wait_result_to_str(pclose_rc);
            ereport!(
                loglevel,
                errcode_for_file_access(),
                errmsg!("command \"%s\" failed", command),
                errdetail_internal!("%s", reason)
            );
            pfree(reason as *mut c_void);
            break 'error;
        }

        /* strip trailing newline and carriage return */
        /* int converted to size_t */
        len = pg_strip_crlf(buf) as usize;
    }

    /* error: */
    pfree(command as *mut c_void);
    /* size_t converted to int */
    len as c_int
}

/*
 * Check permissions for SSL key files.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_ssl_key_file_permissions(
    ssl_key_file_: *const c_char, /* "ssl_key_file" in the C: a parameter cannot shadow the static */
    isServerStart: bool,
) -> bool {
    pg_func!(check_ssl_key_file_permissions);
    let loglevel: c_int = if isServerStart { FATAL } else { LOG };
    let mut buf: MaybeUninit<stat> = MaybeUninit::uninit();

    if stat(ssl_key_file_, buf.as_mut_ptr()) != 0 {
        ereport!(
            loglevel,
            errcode_for_file_access(),
            errmsg!(
                "could not access private key file \"%s\": %m",
                ssl_key_file_
            )
        );
        return false;
    }
    let buf: *const stat = buf.as_ptr();

    /* Key file must be a regular file */
    if S_ISREG((*buf).st_mode) == 0 {
        ereport!(
            loglevel,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!(
                "private key file \"%s\" is not a regular file",
                ssl_key_file_
            )
        );
        return false;
    }

    /*
     * Refuse to load key files owned by users other than us or root, and
     * require no public access to the key file.  If the file is owned by us,
     * require mode 0600 or less.  If owned by root, require 0640 or less to
     * allow read access through either our gid or a supplementary gid that
     * allows us to read system-wide certificates.
     *
     * Note that roughly similar checks are performed in
     * src/interfaces/libpq/fe-secure-openssl.c so any changes here may need
     * to be made there as well.  The environment is different though; this
     * code can assume that we're not running as root.
     *
     * Ideally we would do similar permissions checks on Windows, but it is
     * not clear how that would work since Unix-style permissions may not be
     * available.
     */
    #[cfg(not(any(windows, target_os = "cygwin")))]
    {
        if (*buf).st_uid != geteuid() && (*buf).st_uid != 0 {
            ereport!(
                loglevel,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!(
                    "private key file \"%s\" must be owned by the database user or root",
                    ssl_key_file_
                )
            );
            return false;
        }

        /*
         * st_mode is a 16-bit mode_t on macOS (promoted to int in the C) and
         * a 32-bit unsigned one in glibc; the masks fit in either, so the
         * results are nonzero in the same cases.
         */
        if ((*buf).st_uid == geteuid() && (*buf).st_mode & (S_IRWXG | S_IRWXO) as mode_t != 0)
            || ((*buf).st_uid == 0 && (*buf).st_mode & (S_IWGRP | S_IXGRP | S_IRWXO) as mode_t != 0)
        {
            ereport!(
                loglevel,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!(
                    "private key file \"%s\" has group or world access",
                    ssl_key_file_
                ),
                errdetail!(
                    "File must have permissions u=rw (0600) or less if owned by the database user, or permissions u=rw,g=r (0640) or less if owned by root."
                )
            );
            return false;
        }
    }

    true
}

/*
 * parse_hosts_line
 *
 * Parses a loaded line from the pg_hosts.conf configuration and pulls out the
 * hostname, certificate, key and CA parts in order to build an SNI config in
 * the TLS backend. Validation of the parsed values is left for the TLS backend
 * to implement.
 */
unsafe fn parse_hosts_line(tok_line: *mut TokenizedAuthLine, elevel: c_int) -> *mut HostsLine {
    pg_func!(parse_hosts_line);
    let parsedline: *mut HostsLine;
    let mut tokens: *mut List;
    let mut field: *mut ListCell;
    let mut token: *mut AuthToken;

    parsedline = palloc0(size_of::<HostsLine>()) as *mut HostsLine;
    (*parsedline).sourcefile = pstrdup((*tok_line).file_name);
    (*parsedline).linenumber = (*tok_line).line_num;
    (*parsedline).rawline = pstrdup((*tok_line).raw_line);
    (*parsedline).hostnames = NIL;

    /* Initialize optional fields */
    (*parsedline).ssl_passphrase_cmd = null_mut();
    (*parsedline).ssl_passphrase_reload = false;

    /* Hostname */
    field = list_head((*tok_line).fields);
    tokens = *lfirst(field) as *mut List;
    foreach_ptr!(AuthToken, hostname, hostname__state, tokens, {
        if ((*tokens).length > 1)
            && (strcmp((*hostname).string, c"*".as_ptr()) == 0
                || strcmp((*hostname).string, c"/no_sni/".as_ptr()) == 0)
        {
            ereport!(
                elevel,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!("default and non-SNI entries cannot be mixed with other entries"),
                errcontext!(
                    "line %d of configuration file \"%s\"",
                    (*tok_line).line_num,
                    (*tok_line).file_name
                )
            );
            return null_mut();
        }

        (*parsedline).hostnames = lappend(
            (*parsedline).hostnames,
            pstrdup((*hostname).string) as *mut c_void,
        );
    });

    /* SSL Certificate (Required) */
    field = lnext((*tok_line).fields, field);
    if field.is_null() {
        ereport!(
            elevel,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("missing entry at end of line"),
            errcontext!(
                "line %d of configuration file \"%s\"",
                (*tok_line).line_num,
                (*tok_line).file_name
            )
        );
        return null_mut();
    }
    tokens = *lfirst(field) as *mut List;
    if (*tokens).length > 1 {
        ereport!(
            elevel,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("multiple values specified for SSL certificate"),
            errcontext!(
                "line %d of configuration file \"%s\"",
                (*tok_line).line_num,
                (*tok_line).file_name
            )
        );
        return null_mut();
    }
    token = *linitial(tokens) as *mut AuthToken;
    (*parsedline).ssl_cert = pstrdup((*token).string);

    /* SSL key (Required) */
    field = lnext((*tok_line).fields, field);
    if field.is_null() {
        ereport!(
            elevel,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("missing entry at end of line"),
            errcontext!(
                "line %d of configuration file \"%s\"",
                (*tok_line).line_num,
                (*tok_line).file_name
            )
        );
        return null_mut();
    }
    tokens = *lfirst(field) as *mut List;
    if (*tokens).length > 1 {
        ereport!(
            elevel,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("multiple values specified for SSL key"),
            errcontext!(
                "line %d of configuration file \"%s\"",
                (*tok_line).line_num,
                (*tok_line).file_name
            )
        );
        return null_mut();
    }
    token = *linitial(tokens) as *mut AuthToken;
    (*parsedline).ssl_key = pstrdup((*token).string);

    /* SSL CA (optional) */
    field = lnext((*tok_line).fields, field);
    if field.is_null() {
        return parsedline;
    }
    tokens = *lfirst(field) as *mut List;
    if (*tokens).length > 1 {
        ereport!(
            elevel,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("multiple values specified for SSL CA"),
            errcontext!(
                "line %d of configuration file \"%s\"",
                (*tok_line).line_num,
                (*tok_line).file_name
            )
        );
        return null_mut();
    }
    token = *linitial(tokens) as *mut AuthToken;
    (*parsedline).ssl_ca = pstrdup((*token).string);

    /* SSL Passphrase Command (optional) */
    field = lnext((*tok_line).fields, field);
    if !field.is_null() {
        tokens = *lfirst(field) as *mut List;
        if (*tokens).length > 1 {
            ereport!(
                elevel,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!("multiple values specified for SSL passphrase command"),
                errcontext!(
                    "line %d of configuration file \"%s\"",
                    (*tok_line).line_num,
                    (*tok_line).file_name
                )
            );
            return null_mut();
        }
        token = *linitial(tokens) as *mut AuthToken;
        (*parsedline).ssl_passphrase_cmd = pstrdup((*token).string);

        /*
         * SSL Passphrase Command support reload (optional). This field is
         * only supported if there was a passphrase command parsed first, so
         * nest it under the previous token.
         */
        field = lnext((*tok_line).fields, field);
        if !field.is_null() {
            tokens = *lfirst(field) as *mut List;
            token = *linitial(tokens) as *mut AuthToken;

            /*
             * There should be no more tokens after this, if there are break
             * parsing and report error to avoid silently accepting incorrect
             * config.
             */
            if !lnext((*tok_line).fields, field).is_null() {
                ereport!(
                    elevel,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!("extra fields at end of line"),
                    errcontext!(
                        "line %d of configuration file \"%s\"",
                        (*tok_line).line_num,
                        (*tok_line).file_name
                    )
                );
                return null_mut();
            }

            if (*tokens).length > 1
                || !parse_bool(
                    (*token).string,
                    &raw mut (*parsedline).ssl_passphrase_reload,
                )
            {
                ereport!(
                    elevel,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!("incorrect syntax for boolean value SSL_passphrase_cmd_reload"),
                    errcontext!(
                        "line %d of configuration file \"%s\"",
                        (*tok_line).line_num,
                        (*tok_line).file_name
                    )
                );
                return null_mut();
            }
        }
    }

    parsedline
}

/*
 * load_hosts
 *
 * Reads and parses the pg_hosts.conf configuration file and passes back a List
 * of HostsLine elements containing the parsed lines, or NIL in case of an empty
 * file.  The list is returned in the hosts parameter. The function will return
 * a HostsFileLoadResult value detailing the result of the operation.  When
 * the hosts configuration failed to load, the err_msg variable may have more
 * information in case it was passed as non-NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn load_hosts(
    hosts: *mut *mut List,
    err_msg: *mut *mut c_char,
) -> HostsFileLoadResult {
    let file: *mut FILE;
    let mut line: *mut ListCell;
    let mut hosts_lines: *mut List = NIL;
    let mut parsed_lines: *mut List = NIL;
    let mut newline: *mut HostsLine;
    let mut ok: bool = true;

    /*
     * If we cannot return results then error out immediately. This implies
     * API misuse or a similar kind of programmer error.
     */
    if hosts.is_null() {
        if !err_msg.is_null() {
            *err_msg = psprintf!(
                "cannot load config from \"%s\", return variable missing",
                HostsFileName
            );
        }
        return HOSTSFILE_LOAD_FAILED;
    }
    *hosts = NIL;

    /*
     * This is not an auth file per se, but it is using the same file format
     * as the pg_hba and pg_ident files and thus the same code infrastructure.
     * A future TODO might be to rename the supporting code with a more
     * generic name?
     */
    file = open_auth_file(HostsFileName, LOG, 0, err_msg);
    if file.is_null() {
        if *errno() == ENOENT {
            return HOSTSFILE_MISSING;
        }

        return HOSTSFILE_LOAD_FAILED;
    }

    tokenize_auth_file(HostsFileName, file, &raw mut hosts_lines, LOG, 0);

    foreach!(line, hosts_lines, {
        let tok_line: *mut TokenizedAuthLine = *lfirst(line) as *mut TokenizedAuthLine;

        /*
         * Mark processing as not-ok in case lines are found with errors in
         * tokenization (.err_msg is set) or during parsing.
         */
        if !(*tok_line).err_msg.is_null() || {
            newline = parse_hosts_line(tok_line, LOG);
            newline.is_null()
        } {
            ok = false;
            continue;
        }

        parsed_lines = lappend(parsed_lines, newline as *mut c_void);
    });

    /* Free memory from tokenizer */
    free_auth_file(file, 0);
    *hosts = parsed_lines;

    if !ok {
        if !err_msg.is_null() {
            *err_msg = psprintf!(
                "loading config from \"%s\" failed due to parsing error",
                HostsFileName
            );
        }
        return HOSTSFILE_LOAD_FAILED;
    }

    if parsed_lines == NIL {
        return HOSTSFILE_EMPTY;
    }

    HOSTSFILE_LOAD_OK
}
