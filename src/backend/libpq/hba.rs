/*-------------------------------------------------------------------------
 *
 * hba.rs
 *	  Routines to handle host based authentication (that's the scheme
 *	  wherein you authenticate a user by seeing what IP address the system
 *	  says he comes from and choosing authentication method based on it).
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/libpq/hba.rs
 *
 * Ported from hba.c.
 *
 * Port notes.
 *
 * The statement macros INVALID_AUTH_OPTION, REQUIRE_AUTH_OPTION,
 * MANDATORY_AUTH_ARG, IDENT_FIELD_ABSENT and IDENT_MULTI_VALUE report an
 * error and return from the function that uses them, whose locals
 * (elevel, line_num, file_name, err_msg, hbaline) they name.  Each is a
 * macro_rules! defined inside the one function that uses it, after those
 * locals, so that the names resolve to them as the C's do; the expansion is
 * the C's statement for statement.
 *
 * The C's gotos in tokenize_auth_file() ("goto process_line", "goto
 * next_line") are breaks out of the labelled blocks 'process_line and
 * 'next_line, which the code at each label follows.
 *
 * A string literal that the C assigns to *err_msg (a char *) is cast to
 * that type.  `_(x)` is gettext(x); gettext_noop(x) is the bare literal.
 *
 * The C's `tokens->length` is read as `(*tokens).length`.  `a->s6_addr[i]`
 * is `(*s6_addr(&raw const a->sin6_addr))[i]` (see pg_sys::libc::s6_addr).
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{CStr, c_char, c_int, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::{
    ENOENT, atoi, errno, isblank, memcpy, s6_addr, strchr, strcmp, strcpy, strlen, strncmp, strstr,
};
use pg_sys::*;

pg_check_decl!(free_auth_file(_, _));
pg_check_decl!(open_auth_file(_, _, _, _));
pg_check_decl!(tokenize_auth_file(_, _, _, _, _));
pg_check_decl!(parse_hba_line(_, _));
pg_check_decl!(load_hba());
pg_check_decl!(parse_ident_line(_, _));
pg_check_decl!(check_usermap(_, _, _, _));
pg_check_decl!(load_ident());
pg_check_decl!(hba_getauthmethod(_));
pg_check_decl!(hba_authname(_));

/* callback data for check_network_callback */
#[repr(C)]
struct check_network_data {
    method: IPCompareMethod, /* test method */
    raddr: *mut SockAddr,    /* client's actual address */
    result: bool,            /* set to true if match */
}

/* Layout of the C's struct (sizeof and offsetof, compiled on arm64 macOS) */
const _: () = assert!(size_of::<check_network_data>() == 24);
const _: () = assert!(core::mem::align_of::<check_network_data>() == 8);
const _: () = assert!(core::mem::offset_of!(check_network_data, method) == 0);
const _: () = assert!(core::mem::offset_of!(check_network_data, raddr) == 8);
const _: () = assert!(core::mem::offset_of!(check_network_data, result) == 16);

#[repr(C)]
struct tokenize_error_callback_arg {
    filename: *const c_char,
    linenum: c_int,
}

/* Layout of the C's struct (sizeof and offsetof, compiled on arm64 macOS) */
const _: () = assert!(size_of::<tokenize_error_callback_arg>() == 16);
const _: () = assert!(core::mem::align_of::<tokenize_error_callback_arg>() == 8);
const _: () = assert!(core::mem::offset_of!(tokenize_error_callback_arg, filename) == 0);
const _: () = assert!(core::mem::offset_of!(tokenize_error_callback_arg, linenum) == 8);

/* #define token_has_regexp(t)	(t->regex != NULL) */
#[inline(always)]
unsafe fn token_has_regexp(t: *const AuthToken) -> bool {
    !(*t).regex.is_null()
}

/* #define token_is_member_check(t)	(!t->quoted && t->string[0] == '+') */
#[inline(always)]
unsafe fn token_is_member_check(t: *const AuthToken) -> bool {
    !(*t).quoted && *(*t).string == b'+' as c_char
}

/* #define token_is_keyword(t, k)	(!t->quoted && strcmp(t->string, k) == 0) */
#[inline(always)]
unsafe fn token_is_keyword(t: *const AuthToken, k: *const c_char) -> bool {
    !(*t).quoted && strcmp((*t).string, k) == 0
}

/* #define token_matches(t, k)  (strcmp(t->string, k) == 0) */
#[inline(always)]
unsafe fn token_matches(t: *const AuthToken, k: *const c_char) -> bool {
    strcmp((*t).string, k) == 0
}

/* #define token_matches_insensitive(t,k) (pg_strcasecmp(t->string, k) == 0) */
#[inline(always)]
unsafe fn token_matches_insensitive(t: *const AuthToken, k: *const c_char) -> bool {
    pg_strcasecmp((*t).string, k) == 0
}

/*
 * Memory context holding the list of TokenizedAuthLines when parsing
 * HBA or ident configuration files.  This is created when opening the first
 * file (depth of CONF_FILE_START_DEPTH).
 */
static mut tokenize_context: MemoryContext = null_mut();

/*
 * pre-parsed content of HBA config file: list of HbaLine structs.
 * parsed_hba_context is the memory context where it lives.
 */
static mut parsed_hba_lines: *mut List = NIL;
static mut parsed_hba_context: MemoryContext = null_mut();

/*
 * pre-parsed content of ident mapping file: list of IdentLine structs.
 * parsed_ident_context is the memory context where it lives.
 */
static mut parsed_ident_lines: *mut List = NIL;
static mut parsed_ident_context: MemoryContext = null_mut();

/*
 * The following character array represents the names of the authentication
 * methods that are supported by PostgreSQL.
 *
 * Note: keep this in sync with the UserAuth enum in hba.h.
 */
static UserAuthName: [&CStr; 15] = [
    c"reject",
    c"implicit reject", /* Not a user-visible option */
    c"trust",
    c"ident",
    c"password",
    c"md5",
    c"scram-sha-256",
    c"gss",
    c"sspi",
    c"pam",
    c"bsd",
    c"ldap",
    c"cert",
    c"peer",
    c"oauth",
];

/*
 * Make sure UserAuthName[] tracks additions to the UserAuth enum
 */
const _: () = assert!(
    UserAuthName.len() == (USER_AUTH_LAST + 1) as usize,
    "UserAuthName[] must match the UserAuth enum"
);

fn pg_isblank(c: c_char) -> bool {
    /* don't accept non-ASCII data */
    IS_HIGHBIT_SET(c) == 0 && unsafe { isblank(c as c_int) } != 0
}

/*
 * Grab one token out of the string pointed to by *lineptr.
 *
 * Tokens are strings of non-blank characters bounded by blank characters,
 * commas, beginning of line, and end of line.  Blank means space or tab.
 *
 * Tokens can be delimited by double quotes (this allows the inclusion of
 * commas, blanks, and '#', but not newlines).  As in SQL, write two
 * double-quotes to represent a double quote.
 *
 * Comments (started by an unquoted '#') are skipped, i.e. the remainder
 * of the line is ignored.
 *
 * (Note that line continuation processing happens before tokenization.
 * Thus, if a continuation occurs within quoted text or a comment, the
 * quoted text or comment is considered to continue to the next line.)
 *
 * The token, if any, is returned into buf (replacing any previous
 * contents), and *lineptr is advanced past the token.
 *
 * Also, we set *initial_quote to indicate whether there was quoting before
 * the first character.  (We use that to prevent "@x" from being treated
 * as a file inclusion request.  Note that @"x" should be so treated;
 * we want to allow that to support embedded spaces in file paths.)
 *
 * We set *terminating_comma to indicate whether the token is terminated by a
 * comma (which is not returned, nor advanced over).
 *
 * The only possible error condition is lack of terminating quote, but we
 * currently do not detect that, but just return the rest of the line.
 *
 * If successful: store dequoted token in buf and return true.
 * If no more tokens on line: set buf to empty and return false.
 */
unsafe fn next_token(
    lineptr: *mut *mut c_char,
    buf: StringInfo,
    initial_quote: *mut bool,
    terminating_comma: *mut bool,
) -> bool {
    let mut c: c_int;
    let mut in_quote: bool = false;
    let mut was_quote: bool = false;
    let mut saw_quote: bool = false;

    /* Initialize output parameters */
    resetStringInfo(buf);
    *initial_quote = false;
    *terminating_comma = false;

    /* Move over any whitespace and commas preceding the next token */
    loop {
        /* c = (*(*lineptr)++) */
        c = **lineptr as c_int;
        *lineptr = (*lineptr).add(1);
        if !(c != b'\0' as c_int && (pg_isblank(c as c_char) || c == b',' as c_int)) {
            break;
        }
    }

    /*
     * Build a token in buf of next characters up to EOL, unquoted comma, or
     * unquoted whitespace.
     */
    while c != b'\0' as c_int && (!pg_isblank(c as c_char) || in_quote) {
        /* skip comments to EOL */
        if c == b'#' as c_int && !in_quote {
            loop {
                /* c = (*(*lineptr)++) */
                c = **lineptr as c_int;
                *lineptr = (*lineptr).add(1);
                if c == b'\0' as c_int {
                    break;
                }
            }
            break;
        }

        /* we do not pass back a terminating comma in the token */
        if c == b',' as c_int && !in_quote {
            *terminating_comma = true;
            break;
        }

        if c != b'"' as c_int || was_quote {
            appendStringInfoChar(buf, c as c_char);
        }

        /* Literal double-quote is two double-quotes */
        if in_quote && c == b'"' as c_int {
            was_quote = !was_quote;
        } else {
            was_quote = false;
        }

        if c == b'"' as c_int {
            in_quote = !in_quote;
            saw_quote = true;
            if (*buf).len == 0 {
                *initial_quote = true;
            }
        }

        /* c = *(*lineptr)++ */
        c = **lineptr as c_int;
        *lineptr = (*lineptr).add(1);
    }

    /*
     * Un-eat the char right after the token (critical in case it is '\0',
     * else next call will read past end of string).
     */
    *lineptr = (*lineptr).sub(1);

    return saw_quote || (*buf).len > 0;
}

/*
 * Construct a palloc'd AuthToken struct, copying the given string.
 */
unsafe fn make_auth_token(token: *const c_char, quoted: bool) -> *mut AuthToken {
    let authtoken: *mut AuthToken;
    let toklen: c_int;

    toklen = strlen(token) as c_int;
    /* we copy string into same palloc block as the struct */
    authtoken = palloc0(
        size_of::<AuthToken>()
            .wrapping_add(toklen as usize)
            .wrapping_add(1),
    ) as *mut AuthToken;
    (*authtoken).string = (authtoken as *mut c_char).add(size_of::<AuthToken>());
    (*authtoken).quoted = quoted;
    (*authtoken).regex = null_mut();
    memcpy(
        (*authtoken).string.cast(),
        token.cast(),
        (toklen.wrapping_add(1)) as usize,
    );

    return authtoken;
}

/*
 * Free an AuthToken, that may include a regular expression that needs
 * to be cleaned up explicitly.
 */
unsafe fn free_auth_token(token: *mut AuthToken) {
    if token_has_regexp(token) {
        pg_regfree((*token).regex);
    }
}

/*
 * Copy a AuthToken struct into freshly palloc'd memory.
 */
unsafe fn copy_auth_token(in_: *mut AuthToken) -> *mut AuthToken {
    let out: *mut AuthToken = make_auth_token((*in_).string, (*in_).quoted);

    return out;
}

/*
 * Compile the regular expression and store it in the AuthToken given in
 * input.  Returns the result of pg_regcomp().  On error, the details are
 * stored in "err_msg".
 */
unsafe fn regcomp_auth_token(
    token: *mut AuthToken,
    filename: *mut c_char,
    line_num: c_int,
    err_msg: *mut *mut c_char,
    elevel: c_int,
) -> c_int {
    pg_func!(regcomp_auth_token);
    let wstr: *mut pg_wchar;
    let wlen: c_int;
    let rc: c_int;

    Assert!((*token).regex.is_null());

    if *(*token).string != b'/' as c_char {
        return 0; /* nothing to compile */
    }

    (*token).regex = palloc0_object::<regex_t>();
    wstr = palloc(
        strlen((*token).string.add(1))
            .wrapping_add(1)
            .wrapping_mul(size_of::<pg_wchar>()),
    ) as *mut pg_wchar;
    wlen = pg_mb2wchar_with_len(
        (*token).string.add(1),
        wstr,
        strlen((*token).string.add(1)) as c_int,
    );

    rc = pg_regcomp(
        (*token).regex,
        wstr,
        wlen as usize,
        REG_ADVANCED,
        C_COLLATION_OID as Oid,
    );

    if rc != 0 {
        /* uninitialized in the C */
        let mut errstr: [c_char; 100] = [0; 100];

        pg_regerror(
            rc,
            (*token).regex,
            errstr.as_mut_ptr(),
            size_of::<[c_char; 100]>(),
        );
        ereport!(
            elevel,
            errcode(ERRCODE_INVALID_REGULAR_EXPRESSION),
            errmsg!(
                "invalid regular expression \"%s\": %s",
                (*token).string.add(1),
                errstr.as_ptr()
            ),
            errcontext!("line %d of configuration file \"%s\"", line_num, filename)
        );

        *err_msg = psprintf!(
            "invalid regular expression \"%s\": %s",
            (*token).string.add(1),
            errstr.as_ptr()
        );
    }

    pfree(wstr.cast());
    return rc;
}

/*
 * Execute a regular expression computed in an AuthToken, checking for a match
 * with the string specified in "match".  The caller may optionally give an
 * array to store the matches.  Returns the result of pg_regexec().
 */
unsafe fn regexec_auth_token(
    match_: *const c_char,
    token: *mut AuthToken,
    nmatch: usize,
    pmatch: *mut regmatch_t,
) -> c_int {
    let wmatchstr: *mut pg_wchar;
    let wmatchlen: c_int;
    let r: c_int;

    Assert!(*(*token).string == b'/' as c_char && !(*token).regex.is_null());

    wmatchstr = palloc(
        strlen(match_)
            .wrapping_add(1)
            .wrapping_mul(size_of::<pg_wchar>()),
    ) as *mut pg_wchar;
    wmatchlen = pg_mb2wchar_with_len(match_, wmatchstr, strlen(match_) as c_int);

    r = pg_regexec(
        (*token).regex,
        wmatchstr,
        wmatchlen as usize,
        0,
        null_mut(),
        nmatch,
        pmatch,
        0,
    );

    pfree(wmatchstr.cast());
    return r;
}

/*
 * Tokenize one HBA field from a line, handling file inclusion and comma lists.
 *
 * filename: current file's pathname (needed to resolve relative pathnames)
 * *lineptr: current line pointer, which will be advanced past field
 *
 * In event of an error, log a message at ereport level elevel, and also
 * set *err_msg to a string describing the error.  Note that the result
 * may be non-NIL anyway, so *err_msg must be tested to determine whether
 * there was an error.
 *
 * The result is a List of AuthToken structs, one for each token in the field,
 * or NIL if we reached EOL.
 */
unsafe fn next_field_expand(
    filename: *const c_char,
    lineptr: *mut *mut c_char,
    elevel: c_int,
    depth: c_int,
    err_msg: *mut *mut c_char,
) -> *mut List {
    /* uninitialized in the C */
    let mut buf: StringInfoData = core::mem::zeroed();
    let mut trailing_comma: bool = false;
    let mut initial_quote: bool = false;
    let mut tokens: *mut List = NIL;

    initStringInfo(&raw mut buf);

    loop {
        if !next_token(
            lineptr,
            &raw mut buf,
            &raw mut initial_quote,
            &raw mut trailing_comma,
        ) {
            break;
        }

        /* Is this referencing a file? */
        if !initial_quote && buf.len > 1 && *buf.data == b'@' as c_char {
            tokens = tokenize_expand_file(
                tokens,
                filename,
                buf.data.add(1),
                elevel,
                depth + 1,
                err_msg,
            );
        } else {
            let oldcxt: MemoryContext;

            /*
             * lappend() may do its own allocations, so move to the context
             * for the list of tokens.
             */
            oldcxt = MemoryContextSwitchTo(tokenize_context);
            tokens = lappend(tokens, make_auth_token(buf.data, initial_quote).cast());
            MemoryContextSwitchTo(oldcxt);
        }
        if !(trailing_comma && (*err_msg).is_null()) {
            break;
        }
    }

    pfree(buf.data.cast());

    return tokens;
}

/*
 * tokenize_include_file
 *		Include a file from another file into an hba "field".
 *
 * Opens and tokenises a file included from another authentication file
 * with one of the include records ("include", "include_if_exists" or
 * "include_dir"), and assign all values found to an existing list of
 * list of AuthTokens.
 *
 * All new tokens are allocated in the memory context dedicated to the
 * tokenization, aka tokenize_context.
 *
 * If missing_ok is true, ignore a missing file.
 *
 * In event of an error, log a message at ereport level elevel, and also
 * set *err_msg to a string describing the error.  Note that the result
 * may be non-NIL anyway, so *err_msg must be tested to determine whether
 * there was an error.
 */
unsafe fn tokenize_include_file(
    outer_filename: *const c_char,
    inc_filename: *const c_char,
    tok_lines: *mut *mut List,
    elevel: c_int,
    depth: c_int,
    missing_ok: bool,
    err_msg: *mut *mut c_char,
) {
    pg_func!(tokenize_include_file);
    let inc_fullname: *mut c_char;
    let inc_file: *mut FILE;

    inc_fullname = AbsoluteConfigLocation(inc_filename, outer_filename);
    inc_file = open_auth_file(inc_fullname, elevel, depth, err_msg);

    if inc_file.is_null() {
        if *errno() == ENOENT && missing_ok {
            ereport!(
                elevel,
                errmsg!("skipping missing authentication file \"%s\"", inc_fullname)
            );
            *err_msg = null_mut();
            pfree(inc_fullname.cast());
            return;
        }

        /* error in err_msg, so leave and report */
        pfree(inc_fullname.cast());
        Assert!(!err_msg.is_null());
        return;
    }

    tokenize_auth_file(inc_fullname, inc_file, tok_lines, elevel, depth);
    free_auth_file(inc_file, depth);
    pfree(inc_fullname.cast());
}

/*
 * tokenize_expand_file
 *		Expand a file included from another file into an hba "field"
 *
 * Opens and tokenises a file included from another HBA config file with @,
 * and returns all values found therein as a flat list of AuthTokens.  If a
 * @-token or include record is found, recursively expand it.  The newly
 * read tokens are appended to "tokens" (so that foo,bar,@baz does what you
 * expect).  All new tokens are allocated in the memory context dedicated
 * to the list of TokenizedAuthLines, aka tokenize_context.
 *
 * In event of an error, log a message at ereport level elevel, and also
 * set *err_msg to a string describing the error.  Note that the result
 * may be non-NIL anyway, so *err_msg must be tested to determine whether
 * there was an error.
 */
unsafe fn tokenize_expand_file(
    mut tokens: *mut List,
    outer_filename: *const c_char,
    inc_filename: *const c_char,
    elevel: c_int,
    depth: c_int,
    err_msg: *mut *mut c_char,
) -> *mut List {
    let inc_fullname: *mut c_char;
    let inc_file: *mut FILE;
    let mut inc_lines: *mut List = NIL;
    let mut inc_line: *mut ListCell;

    inc_fullname = AbsoluteConfigLocation(inc_filename, outer_filename);
    inc_file = open_auth_file(inc_fullname, elevel, depth, err_msg);

    if inc_file.is_null() {
        /* error already logged */
        pfree(inc_fullname.cast());
        return tokens;
    }

    /*
     * There is possible recursion here if the file contains @ or an include
     * record.
     */
    tokenize_auth_file(inc_fullname, inc_file, &raw mut inc_lines, elevel, depth);

    pfree(inc_fullname.cast());

    /*
     * Move all the tokens found in the file to the tokens list.  These are
     * already saved in tokenize_context.
     */
    foreach!(inc_line, inc_lines, {
        let tok_line: *mut TokenizedAuthLine = *lfirst(inc_line) as *mut TokenizedAuthLine;
        let mut inc_field: *mut ListCell;

        /* If any line has an error, propagate that up to caller */
        if !(*tok_line).err_msg.is_null() {
            *err_msg = pstrdup((*tok_line).err_msg);
            break;
        }

        foreach!(inc_field, (*tok_line).fields, {
            let inc_tokens: *mut List = *lfirst(inc_field) as *mut List;
            let mut inc_token: *mut ListCell;

            foreach!(inc_token, inc_tokens, {
                let token: *mut AuthToken = *lfirst(inc_token) as *mut AuthToken;
                let oldcxt: MemoryContext;

                /*
                 * lappend() may do its own allocations, so move to the
                 * context for the list of tokens.
                 */
                oldcxt = MemoryContextSwitchTo(tokenize_context);
                tokens = lappend(tokens, token.cast());
                MemoryContextSwitchTo(oldcxt);
            });
        });
    });

    free_auth_file(inc_file, depth);
    return tokens;
}

/*
 * free_auth_file
 *		Free a file opened by open_auth_file().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn free_auth_file(file: *mut FILE, depth: c_int) {
    FreeFile(file);

    /* If this is the last cleanup, remove the tokenization context */
    if depth == CONF_FILE_START_DEPTH {
        MemoryContextDelete(tokenize_context);
        tokenize_context = null_mut();
    }
}

/*
 * open_auth_file
 *		Open the given file.
 *
 * filename: the absolute path to the target file
 * elevel: message logging level
 * depth: recursion level when opening the file
 * err_msg: details about the error
 *
 * Return value is the opened file.  On error, returns NULL with details
 * about the error stored in "err_msg".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn open_auth_file(
    filename: *const c_char,
    elevel: c_int,
    depth: c_int,
    err_msg: *mut *mut c_char,
) -> *mut FILE {
    pg_func!(open_auth_file);
    let file: *mut FILE;

    /*
     * Reject too-deep include nesting depth.  This is just a safety check to
     * avoid dumping core due to stack overflow if an include file loops back
     * to itself.  The maximum nesting depth is pretty arbitrary.
     */
    if depth > CONF_FILE_MAX_DEPTH {
        ereport!(
            elevel,
            errcode_for_file_access(),
            errmsg!(
                "could not open file \"%s\": maximum nesting depth exceeded",
                filename
            )
        );
        if !err_msg.is_null() {
            *err_msg = psprintf!(
                "could not open file \"%s\": maximum nesting depth exceeded",
                filename
            );
        }
        return null_mut();
    }

    file = AllocateFile(filename, c"r".as_ptr());
    if file.is_null() {
        let save_errno: c_int = *errno();

        ereport!(
            elevel,
            errcode_for_file_access(),
            errmsg!("could not open file \"%s\": %m", filename)
        );
        if !err_msg.is_null() {
            *errno() = save_errno;
            *err_msg = psprintf!("could not open file \"%s\": %m", filename);
        }
        /* the caller may care about some specific errno */
        *errno() = save_errno;
        return null_mut();
    }

    /*
     * When opening the top-level file, create the memory context used for the
     * tokenization.  This will be closed with this file when coming back to
     * this level of cleanup.
     */
    if depth == CONF_FILE_START_DEPTH {
        /*
         * A context may be present, but assume that it has been eliminated
         * already.
         */
        tokenize_context = AllocSetContextCreate(
            CurrentMemoryContext,
            c"tokenize_context",
            /* ALLOCSET_START_SMALL_SIZES */
            ALLOCSET_SMALL_MINSIZE as Size,
            ALLOCSET_SMALL_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
    }

    return file;
}

/*
 * error context callback for tokenize_auth_file()
 */
unsafe extern "C" fn tokenize_error_callback(arg: *mut c_void) {
    let callback_arg: *mut tokenize_error_callback_arg = arg as *mut tokenize_error_callback_arg;

    errcontext!(
        "line %d of configuration file \"%s\"",
        (*callback_arg).linenum,
        (*callback_arg).filename
    );
}

/*
 * tokenize_auth_file
 *		Tokenize the given file.
 *
 * The output is a list of TokenizedAuthLine structs; see the struct definition
 * in libpq/hba.h.  This is the central piece in charge of parsing the
 * authentication files.  All the operations of this function happen in its own
 * local memory context, easing the cleanup of anything allocated here.  This
 * matters a lot when reloading authentication files in the postmaster.
 *
 * filename: the absolute path to the target file
 * file: the already-opened target file
 * tok_lines: receives output list, saved into tokenize_context
 * elevel: message logging level
 * depth: level of recursion when tokenizing the target file
 *
 * Errors are reported by logging messages at ereport level elevel and by
 * adding TokenizedAuthLine structs containing non-null err_msg fields to the
 * output list.
 */
/*
 * (unused_assignments: callback_arg is read through tokenerrcontext.arg by
 * tokenize_error_callback(); the err_msg stored before the C's "break" on a
 * read error is never read, in the C too.)
 */
#[allow(unused_assignments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tokenize_auth_file(
    filename: *const c_char,
    file: *mut FILE,
    tok_lines: *mut *mut List,
    elevel: c_int,
    depth: c_int,
) {
    pg_func!(tokenize_auth_file);
    let mut line_number: c_int = 1;
    /* uninitialized in the C */
    let mut buf: StringInfoData = core::mem::zeroed();
    let linecxt: MemoryContext;
    let funccxt: MemoryContext; /* context of this function's caller */
    /* uninitialized in the C */
    let mut tokenerrcontext = ErrorContextCallback {
        previous: null_mut(),
        callback: None,
        arg: null_mut(),
    };
    /* uninitialized in the C */
    let mut callback_arg = tokenize_error_callback_arg {
        filename: core::ptr::null(),
        linenum: 0,
    };

    Assert!(!tokenize_context.is_null());

    callback_arg.filename = filename;
    callback_arg.linenum = line_number;

    tokenerrcontext.callback = Some(tokenize_error_callback);
    tokenerrcontext.arg = (&raw mut callback_arg) as *mut c_void;
    tokenerrcontext.previous = error_context_stack;
    error_context_stack = &raw mut tokenerrcontext;

    /*
     * Do all the local tokenization in its own context, to ease the cleanup
     * of any memory allocated while tokenizing.
     */
    linecxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"tokenize_auth_file",
        /* ALLOCSET_SMALL_SIZES */
        ALLOCSET_SMALL_MINSIZE as Size,
        ALLOCSET_SMALL_INITSIZE as Size,
        ALLOCSET_SMALL_MAXSIZE as Size,
    );
    funccxt = MemoryContextSwitchTo(linecxt);

    initStringInfo(&raw mut buf);

    if depth == CONF_FILE_START_DEPTH {
        *tok_lines = NIL;
    }

    'lines: while feof(file) == 0 && ferror(file) == 0 {
        let tok_line: *mut TokenizedAuthLine;
        let mut oldcxt: MemoryContext;
        let mut lineptr: *mut c_char;
        let mut current_line: *mut List = NIL;
        let mut err_msg: *mut c_char = null_mut();
        let mut last_backslash_buflen: c_int = 0;
        let mut continuations: c_int = 0;

        /* Collect the next input line, handling backslash continuations */
        resetStringInfo(&raw mut buf);

        while pg_get_line_append(file, &raw mut buf, null_mut()) {
            /* Strip trailing newline, including \r in case we're on Windows */
            buf.len = pg_strip_crlf(buf.data);

            /*
             * Check for backslash continuation.  The backslash must be after
             * the last place we found a continuation, else two backslashes
             * followed by two \n's would behave surprisingly.
             */
            if buf.len > last_backslash_buflen
                && *buf.data.offset((buf.len - 1) as isize) == b'\\' as c_char
            {
                /* Continuation, so strip it and keep reading */
                buf.len -= 1;
                *buf.data.offset(buf.len as isize) = b'\0' as c_char;
                last_backslash_buflen = buf.len;
                continuations = continuations.wrapping_add(1);
                continue;
            }

            /* Nope, so we have the whole line */
            break;
        }

        if ferror(file) != 0 {
            /* I/O error! */
            let save_errno: c_int = *errno();

            ereport!(
                elevel,
                errcode_for_file_access(),
                errmsg!("could not read file \"%s\": %m", filename)
            );
            *errno() = save_errno;
            err_msg = psprintf!("could not read file \"%s\": %m", filename);
            break 'lines;
        }

        /* Parse fields */
        lineptr = buf.data;
        while *lineptr != 0 && err_msg.is_null() {
            let current_field: *mut List;

            current_field =
                next_field_expand(filename, &raw mut lineptr, elevel, depth, &raw mut err_msg);
            /* add field to line, unless we are at EOL or comment start */
            if current_field != NIL {
                /*
                 * lappend() may do its own allocations, so move to the
                 * context for the list of tokens.
                 */
                oldcxt = MemoryContextSwitchTo(tokenize_context);
                current_line = lappend(current_line, current_field.cast());
                MemoryContextSwitchTo(oldcxt);
            }
        }

        'next_line: {
            'process_line: {
                /*
                 * Reached EOL; no need to emit line to TokenizedAuthLine list if it's
                 * boring.
                 */
                if current_line == NIL && err_msg.is_null() {
                    break 'next_line;
                }

                /* If the line is valid, check if that's an include directive */
                if err_msg.is_null() && list_length(current_line) == 2 {
                    let first: *mut AuthToken;
                    let second: *mut AuthToken;

                    first =
                        *linitial(linitial_node::<List>(T_List, current_line)) as *mut AuthToken;
                    second =
                        *linitial(lsecond_node::<List>(T_List, current_line)) as *mut AuthToken;

                    if strcmp((*first).string, c"include".as_ptr()) == 0 {
                        tokenize_include_file(
                            filename,
                            (*second).string,
                            tok_lines,
                            elevel,
                            depth + 1,
                            false,
                            &raw mut err_msg,
                        );

                        if !err_msg.is_null() {
                            break 'process_line;
                        }

                        /*
                         * tokenize_auth_file() has taken care of creating the
                         * TokenizedAuthLines.
                         */
                        break 'next_line;
                    } else if strcmp((*first).string, c"include_dir".as_ptr()) == 0 {
                        let filenames: *mut *mut c_char;
                        let dir_name: *mut c_char = (*second).string;
                        let mut num_filenames: c_int = 0;
                        /* uninitialized in the C */
                        let mut err_buf: StringInfoData = core::mem::zeroed();

                        filenames = GetConfFilesInDir(
                            dir_name,
                            filename,
                            elevel,
                            &raw mut num_filenames,
                            &raw mut err_msg,
                        );

                        if filenames.is_null() {
                            /* the error is in err_msg, so create an entry */
                            break 'process_line;
                        }

                        initStringInfo(&raw mut err_buf);
                        let mut i: c_int = 0;
                        while i < num_filenames {
                            tokenize_include_file(
                                filename,
                                *filenames.offset(i as isize),
                                tok_lines,
                                elevel,
                                depth + 1,
                                false,
                                &raw mut err_msg,
                            );
                            /* cumulate errors if any */
                            if !err_msg.is_null() {
                                if err_buf.len > 0 {
                                    appendStringInfoChar(&raw mut err_buf, b'\n' as c_char);
                                }
                                appendStringInfoString(&raw mut err_buf, err_msg);
                            }
                            i += 1;
                        }

                        /* clean up things */
                        let mut i: c_int = 0;
                        while i < num_filenames {
                            pfree((*filenames.offset(i as isize)).cast());
                            i += 1;
                        }
                        pfree(filenames.cast());

                        /*
                         * If there were no errors, the line is fully processed,
                         * bypass the general TokenizedAuthLine processing.
                         */
                        if err_buf.len == 0 {
                            break 'next_line;
                        }

                        /* Otherwise, process the cumulated errors, if any. */
                        err_msg = err_buf.data;
                        break 'process_line;
                    } else if strcmp((*first).string, c"include_if_exists".as_ptr()) == 0 {
                        tokenize_include_file(
                            filename,
                            (*second).string,
                            tok_lines,
                            elevel,
                            depth + 1,
                            true,
                            &raw mut err_msg,
                        );
                        if !err_msg.is_null() {
                            break 'process_line;
                        }

                        /*
                         * tokenize_auth_file() has taken care of creating the
                         * TokenizedAuthLines.
                         */
                        break 'next_line;
                    }
                }
            }

            /* process_line: */

            /*
             * General processing: report the error if any and emit line to the
             * TokenizedAuthLine.  This is saved in the memory context dedicated
             * to this list.
             */
            oldcxt = MemoryContextSwitchTo(tokenize_context);
            tok_line = palloc0_object::<TokenizedAuthLine>();
            (*tok_line).fields = current_line;
            (*tok_line).file_name = pstrdup(filename);
            (*tok_line).line_num = line_number;
            (*tok_line).raw_line = pstrdup(buf.data);
            (*tok_line).err_msg = if !err_msg.is_null() {
                pstrdup(err_msg)
            } else {
                null_mut()
            };
            *tok_lines = lappend(*tok_lines, tok_line.cast());
            MemoryContextSwitchTo(oldcxt);
        }

        /* next_line: */
        line_number = line_number.wrapping_add(continuations.wrapping_add(1));
        callback_arg.linenum = line_number;
    }

    MemoryContextSwitchTo(funccxt);
    MemoryContextDelete(linecxt);

    error_context_stack = tokenerrcontext.previous;
}

/*
 * Does user belong to role?
 *
 * userid is the OID of the role given as the attempted login identifier.
 * We check to see if it is a member of the specified role name.
 */
unsafe fn is_member(userid: Oid, role: *const c_char) -> bool {
    let roleid: Oid;

    if !OidIsValid(userid) {
        return false; /* if user not exist, say "no" */
    }

    roleid = get_role_oid(role, true);

    if !OidIsValid(roleid) {
        return false; /* if target role not exist, say "no" */
    }

    /*
     * See if user is directly or indirectly a member of role. For this
     * purpose, a superuser is not considered to be automatically a member of
     * the role, so group auth only applies to explicit membership.
     */
    return is_member_of_role_nosuper(userid, roleid);
}

/*
 * Check AuthToken list for a match to role, allowing group names.
 *
 * Each AuthToken listed is checked one-by-one.  Keywords are processed
 * first (these cannot have regular expressions), followed by regular
 * expressions (if any), the case-insensitive match (if requested) and
 * the exact match.
 */
unsafe fn check_role(
    role: *const c_char,
    roleid: Oid,
    tokens: *mut List,
    case_insensitive: bool,
) -> bool {
    let mut cell: *mut ListCell;
    let mut tok: *mut AuthToken;

    foreach!(cell, tokens, {
        tok = *lfirst(cell) as *mut AuthToken;
        if token_is_member_check(tok) {
            if is_member(roleid, (*tok).string.add(1)) {
                return true;
            }
        } else if token_is_keyword(tok, c"all".as_ptr()) {
            return true;
        } else if token_has_regexp(tok) {
            if regexec_auth_token(role, tok, 0, null_mut()) == REG_OKAY {
                return true;
            }
        } else if case_insensitive {
            if token_matches_insensitive(tok, role) {
                return true;
            }
        } else if token_matches(tok, role) {
            return true;
        }
    });
    return false;
}

/*
 * Check to see if db/role combination matches AuthToken list.
 *
 * Each AuthToken listed is checked one-by-one.  Keywords are checked
 * first (these cannot have regular expressions), followed by regular
 * expressions (if any) and the exact match.
 */
unsafe fn check_db(
    dbname: *const c_char,
    role: *const c_char,
    roleid: Oid,
    tokens: *mut List,
) -> bool {
    let mut cell: *mut ListCell;
    let mut tok: *mut AuthToken;

    foreach!(cell, tokens, {
        tok = *lfirst(cell) as *mut AuthToken;
        if am_walsender && !am_db_walsender {
            /*
             * physical replication walsender connections can only match
             * replication keyword
             */
            if token_is_keyword(tok, c"replication".as_ptr()) {
                return true;
            }
        } else if token_is_keyword(tok, c"all".as_ptr()) {
            return true;
        } else if token_is_keyword(tok, c"sameuser".as_ptr()) {
            if strcmp(dbname, role) == 0 {
                return true;
            }
        } else if token_is_keyword(tok, c"samegroup".as_ptr())
            || token_is_keyword(tok, c"samerole".as_ptr())
        {
            if is_member(roleid, dbname) {
                return true;
            }
        } else if token_is_keyword(tok, c"replication".as_ptr()) {
            continue; /* never match this if not walsender */
        } else if token_has_regexp(tok) {
            if regexec_auth_token(dbname, tok, 0, null_mut()) == REG_OKAY {
                return true;
            }
        } else if token_matches(tok, dbname) {
            return true;
        }
    });
    return false;
}

unsafe fn ipv4eq(a: *mut sockaddr_in, b: *mut sockaddr_in) -> bool {
    return (*a).sin_addr.s_addr == (*b).sin_addr.s_addr;
}

unsafe fn ipv6eq(a: *mut sockaddr_in6, b: *mut sockaddr_in6) -> bool {
    let mut i: c_int;

    i = 0;
    while i < 16 {
        if (*s6_addr(&raw const (*a).sin6_addr))[i as usize]
            != (*s6_addr(&raw const (*b).sin6_addr))[i as usize]
        {
            return false;
        }
        i += 1;
    }

    return true;
}

/*
 * Check whether host name matches pattern.
 */
unsafe fn hostname_match(pattern: *const c_char, actual_hostname: *const c_char) -> bool {
    if *pattern == b'.' as c_char {
        /* suffix match */
        let plen: usize = strlen(pattern);
        let hlen: usize = strlen(actual_hostname);

        if hlen < plen {
            return false;
        }

        return pg_strcasecmp(pattern, actual_hostname.add(hlen - plen)) == 0;
    } else {
        return pg_strcasecmp(pattern, actual_hostname) == 0;
    }
}

/*
 * Check to see if a connecting IP matches a given host name.
 */
unsafe fn check_hostname(port: *mut Port, hostname: *const c_char) -> bool {
    pg_func!(check_hostname);
    let mut gai_result: *mut addrinfo = null_mut();
    let mut gai: *mut addrinfo;
    let mut ret: c_int;
    let mut found: bool;

    /* Quick out if remote host name already known bad */
    if (*port).remote_hostname_resolv < 0 {
        return false;
    }

    /* Lookup remote host name if not already done */
    if (*port).remote_hostname.is_null() {
        /* uninitialized in the C */
        let mut remote_hostname: [c_char; NI_MAXHOST as usize] = [0; NI_MAXHOST as usize];

        ret = pg_getnameinfo_all(
            &raw const (*port).raddr.addr,
            (*port).raddr.salen as c_int,
            remote_hostname.as_mut_ptr(),
            size_of::<[c_char; NI_MAXHOST as usize]>() as c_int,
            null_mut(),
            0,
            NI_NAMEREQD,
        );
        if ret != 0 {
            /* remember failure; don't complain in the postmaster log yet */
            (*port).remote_hostname_resolv = -2;
            (*port).remote_hostname_errcode = ret;
            return false;
        }

        (*port).remote_hostname = pstrdup(remote_hostname.as_ptr());
    }

    /* Now see if remote host name matches this pg_hba line */
    if !hostname_match(hostname, (*port).remote_hostname) {
        return false;
    }

    /* If we already verified the forward lookup, we're done */
    if (*port).remote_hostname_resolv == 1 {
        return true;
    }

    /* Lookup IP from host name and check against original IP */
    ret = getaddrinfo(
        (*port).remote_hostname,
        core::ptr::null(),
        core::ptr::null(),
        &raw mut gai_result,
    );
    if ret != 0 {
        /* remember failure; don't complain in the postmaster log yet */
        (*port).remote_hostname_resolv = -2;
        (*port).remote_hostname_errcode = ret;
        return false;
    }

    found = false;
    gai = gai_result;
    while !gai.is_null() {
        if (*(*gai).ai_addr).sa_family == (*port).raddr.addr.ss_family {
            if (*(*gai).ai_addr).sa_family as c_int == AF_INET {
                if ipv4eq(
                    (*gai).ai_addr as *mut sockaddr_in,
                    (&raw mut (*port).raddr.addr) as *mut sockaddr_in,
                ) {
                    found = true;
                    break;
                }
            } else if (*(*gai).ai_addr).sa_family as c_int == AF_INET6 {
                if ipv6eq(
                    (*gai).ai_addr as *mut sockaddr_in6,
                    (&raw mut (*port).raddr.addr) as *mut sockaddr_in6,
                ) {
                    found = true;
                    break;
                }
            }
        }
        gai = (*gai).ai_next;
    }

    if !gai_result.is_null() {
        freeaddrinfo(gai_result);
    }

    if !found {
        elog!(
            DEBUG2,
            "pg_hba.conf host name \"%s\" rejected because address resolution did not return a match with IP address of client",
            hostname
        );
    }

    (*port).remote_hostname_resolv = if found { 1 } else { -1 };

    return found;
}

/*
 * Check to see if a connecting IP matches the given address and netmask.
 */
unsafe fn check_ip(raddr: *mut SockAddr, addr: *mut sockaddr, mask: *mut sockaddr) -> bool {
    if (*raddr).addr.ss_family == (*addr).sa_family
        && pg_range_sockaddr(
            &raw const (*raddr).addr,
            addr as *const sockaddr_storage,
            mask as *const sockaddr_storage,
        ) != 0
    {
        return true;
    }
    return false;
}

/*
 * pg_foreach_ifaddr callback: does client addr match this machine interface?
 */
unsafe extern "C" fn check_network_callback(
    addr: *mut sockaddr,
    netmask: *mut sockaddr,
    cb_data: *mut c_void,
) {
    let cn: *mut check_network_data = cb_data as *mut check_network_data;
    /* uninitialized in the C */
    let mut mask: sockaddr_storage = core::mem::zeroed();

    /* Already found a match? */
    if (*cn).result {
        return;
    }

    if (*cn).method == ipCmpSameHost {
        /* Make an all-ones netmask of appropriate length for family */
        pg_sockaddr_cidr_mask(&raw mut mask, null_mut(), (*addr).sa_family as c_int);
        (*cn).result = check_ip((*cn).raddr, addr, (&raw mut mask) as *mut sockaddr);
    } else {
        /* Use the netmask of the interface itself */
        (*cn).result = check_ip((*cn).raddr, addr, netmask);
    }
}

/*
 * Use pg_foreach_ifaddr to check a samehost or samenet match
 */
unsafe fn check_same_host_or_net(raddr: *mut SockAddr, method: IPCompareMethod) -> bool {
    pg_func!(check_same_host_or_net);
    /* uninitialized in the C */
    let mut cn = check_network_data {
        method: 0,
        raddr: null_mut(),
        result: false,
    };

    cn.method = method;
    cn.raddr = raddr;
    cn.result = false;

    *errno() = 0;
    if pg_foreach_ifaddr(Some(check_network_callback), (&raw mut cn) as *mut c_void) < 0 {
        ereport!(LOG, errmsg!("error enumerating network interfaces: %m"));
        return false;
    }

    return cn.result;
}

/*
 * Macros used to check and report on invalid configuration options.
 * On error: log a message at level elevel, set *err_msg, and exit the function.
 * These macros are not as general-purpose as they look, because they know
 * what the calling function's error-exit value is.
 *
 * INVALID_AUTH_OPTION = reports when an option is specified for a method where it's
 *						 not supported.
 * REQUIRE_AUTH_OPTION = same as INVALID_AUTH_OPTION, except it also checks if the
 *						 method is actually the one specified. Used as a shortcut when
 *						 the option is only valid for one authentication method.
 * MANDATORY_AUTH_ARG  = check if a required option is set for an authentication method,
 *						 reporting error if it's not.
 *
 * (Each is a macro_rules! inside the function that uses it: INVALID_AUTH_OPTION
 * and REQUIRE_AUTH_OPTION in parse_hba_auth_opt(), MANDATORY_AUTH_ARG in
 * parse_hba_line().)
 */

/*
 * Macros for handling pg_ident problems, similar as above.
 *
 * IDENT_FIELD_ABSENT:
 * Reports when the given ident field ListCell is not populated.
 *
 * IDENT_MULTI_VALUE:
 * Reports when the given ident token List has more than one element.
 *
 * (Both are macro_rules! inside parse_ident_line().)
 */

/*
 * Parse one tokenised line from the hba config file and store the result in a
 * HbaLine structure.
 *
 * If parsing fails, log a message at ereport level elevel, store an error
 * string in tok_line->err_msg, and return NULL.  (Some non-error conditions
 * can also result in such messages.)
 *
 * Note: this function leaks memory when an error occurs.  Caller is expected
 * to have set a memory context that will be reset if this function returns
 * NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parse_hba_line(
    tok_line: *mut TokenizedAuthLine,
    elevel: c_int,
) -> *mut HbaLine {
    pg_func!(parse_hba_line);
    let line_num: c_int = (*tok_line).line_num;
    let file_name: *mut c_char = (*tok_line).file_name;
    let err_msg: *mut *mut c_char = &raw mut (*tok_line).err_msg;
    let mut str: *mut c_char;
    let mut gai_result: *mut addrinfo = null_mut();
    /* uninitialized in the C */
    let mut hints: addrinfo = core::mem::zeroed();
    let mut ret: c_int;
    let cidr_slash: *mut c_char;
    let mut unsupauth: *mut c_char;
    let mut field: *mut ListCell;
    let mut tokens: *mut List;
    let mut tokencell: *mut ListCell;
    let mut token: *mut AuthToken;
    let parsedline: *mut HbaLine;

    /*
     * #define MANDATORY_AUTH_ARG(argvar, argname, authname) \
     * do { \
     *     if (argvar == NULL) { \
     *         ereport(elevel, ...); \
     *         *err_msg = psprintf(...); \
     *         return NULL; \
     *     } \
     * } while (0)
     */
    macro_rules! MANDATORY_AUTH_ARG {
        ($argvar:expr, $argname:expr, $authname:expr) => {
            if ($argvar).is_null() {
                ereport!(
                    elevel,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!(
                        "authentication method \"%s\" requires argument \"%s\" to be set",
                        $authname,
                        $argname
                    ),
                    errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
                );
                *err_msg = psprintf!(
                    "authentication method \"%s\" requires argument \"%s\" to be set",
                    $authname,
                    $argname
                );
                return null_mut();
            }
        };
    }

    parsedline = palloc0_object::<HbaLine>();
    (*parsedline).sourcefile = pstrdup(file_name);
    (*parsedline).linenumber = line_num;
    (*parsedline).rawline = pstrdup((*tok_line).raw_line);

    /* Check the record type. */
    Assert!((*tok_line).fields != NIL);
    field = list_head((*tok_line).fields);
    tokens = *lfirst(field) as *mut List;
    if (*tokens).length > 1 {
        ereport!(
            elevel,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("multiple values specified for connection type"),
            errhint!("Specify exactly one connection type per line."),
            errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
        );
        *err_msg = c"multiple values specified for connection type".as_ptr() as *mut c_char;
        return null_mut();
    }
    token = *linitial(tokens) as *mut AuthToken;
    if strcmp((*token).string, c"local".as_ptr()) == 0 {
        (*parsedline).conntype = ctLocal;
    } else if strcmp((*token).string, c"host".as_ptr()) == 0
        || strcmp((*token).string, c"hostssl".as_ptr()) == 0
        || strcmp((*token).string, c"hostnossl".as_ptr()) == 0
        || strcmp((*token).string, c"hostgssenc".as_ptr()) == 0
        || strcmp((*token).string, c"hostnogssenc".as_ptr()) == 0
    {
        if *(*token).string.add(4) == b's' as c_char {
            /* "hostssl" */
            (*parsedline).conntype = ctHostSSL;
            /* Log a warning if SSL support is not active */
            #[cfg(USE_SSL)]
            {
                if !EnableSSL {
                    ereport!(
                        elevel,
                        errcode(ERRCODE_CONFIG_FILE_ERROR),
                        errmsg!("hostssl record cannot match because SSL is disabled"),
                        errhint!("Set \"ssl = on\" in postgresql.conf."),
                        errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
                    );
                    *err_msg = c"hostssl record cannot match because SSL is disabled".as_ptr()
                        as *mut c_char;
                }
            }
            #[cfg(not(USE_SSL))]
            {
                ereport!(
                    elevel,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!(
                        "hostssl record cannot match because SSL is not supported by this build"
                    ),
                    errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
                );
                *err_msg = c"hostssl record cannot match because SSL is not supported by this build"
                    .as_ptr() as *mut c_char;
            }
        } else if *(*token).string.add(4) == b'g' as c_char {
            /* "hostgssenc" */
            (*parsedline).conntype = ctHostGSS;
            #[cfg(not(ENABLE_GSS))]
            {
                ereport!(
                    elevel,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!(
                        "hostgssenc record cannot match because GSSAPI is not supported by this build"
                    ),
                    errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
                );
                *err_msg =
                    c"hostgssenc record cannot match because GSSAPI is not supported by this build"
                        .as_ptr() as *mut c_char;
            }
        } else if *(*token).string.add(4) == b'n' as c_char
            && *(*token).string.add(6) == b's' as c_char
        {
            (*parsedline).conntype = ctHostNoSSL;
        } else if *(*token).string.add(4) == b'n' as c_char
            && *(*token).string.add(6) == b'g' as c_char
        {
            (*parsedline).conntype = ctHostNoGSS;
        } else {
            /* "host" */
            (*parsedline).conntype = ctHost;
        }
    }
    /* record type */
    else {
        ereport!(
            elevel,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("invalid connection type \"%s\"", (*token).string),
            errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
        );
        *err_msg = psprintf!("invalid connection type \"%s\"", (*token).string);
        return null_mut();
    }

    /* Get the databases. */
    field = lnext((*tok_line).fields, field);
    if field.is_null() {
        ereport!(
            elevel,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("end-of-line before database specification"),
            errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
        );
        *err_msg = c"end-of-line before database specification".as_ptr() as *mut c_char;
        return null_mut();
    }
    (*parsedline).databases = NIL;
    tokens = *lfirst(field) as *mut List;
    foreach!(tokencell, tokens, {
        let tok: *mut AuthToken = copy_auth_token(*lfirst(tokencell) as *mut AuthToken);

        /* Compile a regexp for the database token, if necessary */
        if regcomp_auth_token(tok, file_name, line_num, err_msg, elevel) != 0 {
            return null_mut();
        }

        (*parsedline).databases = lappend((*parsedline).databases, tok.cast());
    });

    /* Get the roles. */
    field = lnext((*tok_line).fields, field);
    if field.is_null() {
        ereport!(
            elevel,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("end-of-line before role specification"),
            errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
        );
        *err_msg = c"end-of-line before role specification".as_ptr() as *mut c_char;
        return null_mut();
    }
    (*parsedline).roles = NIL;
    tokens = *lfirst(field) as *mut List;
    foreach!(tokencell, tokens, {
        let tok: *mut AuthToken = copy_auth_token(*lfirst(tokencell) as *mut AuthToken);

        /* Compile a regexp from the role token, if necessary */
        if regcomp_auth_token(tok, file_name, line_num, err_msg, elevel) != 0 {
            return null_mut();
        }

        (*parsedline).roles = lappend((*parsedline).roles, tok.cast());
    });

    if (*parsedline).conntype != ctLocal {
        /* Read the IP address field. (with or without CIDR netmask) */
        field = lnext((*tok_line).fields, field);
        if field.is_null() {
            ereport!(
                elevel,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!("end-of-line before IP address specification"),
                errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
            );
            *err_msg = c"end-of-line before IP address specification".as_ptr() as *mut c_char;
            return null_mut();
        }
        tokens = *lfirst(field) as *mut List;
        if (*tokens).length > 1 {
            ereport!(
                elevel,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!("multiple values specified for host address"),
                errhint!("Specify one address range per line."),
                errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
            );
            *err_msg = c"multiple values specified for host address".as_ptr() as *mut c_char;
            return null_mut();
        }
        token = *linitial(tokens) as *mut AuthToken;

        if token_is_keyword(token, c"all".as_ptr()) {
            (*parsedline).ip_cmp_method = ipCmpAll;
        } else if token_is_keyword(token, c"samehost".as_ptr()) {
            /* Any IP on this host is allowed to connect */
            (*parsedline).ip_cmp_method = ipCmpSameHost;
        } else if token_is_keyword(token, c"samenet".as_ptr()) {
            /* Any IP on the host's subnets is allowed to connect */
            (*parsedline).ip_cmp_method = ipCmpSameNet;
        } else {
            /* IP and netmask are specified */
            (*parsedline).ip_cmp_method = ipCmpMask;

            /* need a modifiable copy of token */
            str = pstrdup((*token).string);

            /* Check if it has a CIDR suffix and if so isolate it */
            cidr_slash = strchr(str, b'/' as c_int);
            if !cidr_slash.is_null() {
                *cidr_slash = b'\0' as c_char;
            }

            /* Get the IP address either way */
            hints.ai_flags = AI_NUMERICHOST;
            hints.ai_family = AF_UNSPEC;
            hints.ai_socktype = 0;
            hints.ai_protocol = 0;
            hints.ai_addrlen = 0;
            hints.ai_canonname = null_mut();
            hints.ai_addr = null_mut();
            hints.ai_next = null_mut();

            ret = pg_getaddrinfo_all(
                str,
                core::ptr::null(),
                &raw const hints,
                &raw mut gai_result,
            );
            if ret == 0 && !gai_result.is_null() {
                memcpy(
                    (&raw mut (*parsedline).addr).cast(),
                    (*gai_result).ai_addr.cast(),
                    (*gai_result).ai_addrlen as usize,
                );
                (*parsedline).addrlen = (*gai_result).ai_addrlen as c_int;
            } else if ret == EAI_NONAME {
                (*parsedline).hostname = str;
            } else {
                ereport!(
                    elevel,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!("invalid IP address \"%s\": %s", str, gai_strerror(ret)),
                    errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
                );
                *err_msg = psprintf!("invalid IP address \"%s\": %s", str, gai_strerror(ret));
                if !gai_result.is_null() {
                    pg_freeaddrinfo_all(hints.ai_family, gai_result);
                }
                return null_mut();
            }

            pg_freeaddrinfo_all(hints.ai_family, gai_result);

            /* Get the netmask */
            if !cidr_slash.is_null() {
                if !(*parsedline).hostname.is_null() {
                    ereport!(
                        elevel,
                        errcode(ERRCODE_CONFIG_FILE_ERROR),
                        errmsg!(
                            "specifying both host name and CIDR mask is invalid: \"%s\"",
                            (*token).string
                        ),
                        errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
                    );
                    *err_msg = psprintf!(
                        "specifying both host name and CIDR mask is invalid: \"%s\"",
                        (*token).string
                    );
                    return null_mut();
                }

                if pg_sockaddr_cidr_mask(
                    &raw mut (*parsedline).mask,
                    cidr_slash.add(1),
                    (*parsedline).addr.ss_family as c_int,
                ) < 0
                {
                    ereport!(
                        elevel,
                        errcode(ERRCODE_CONFIG_FILE_ERROR),
                        errmsg!("invalid CIDR mask in address \"%s\"", (*token).string),
                        errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
                    );
                    *err_msg = psprintf!("invalid CIDR mask in address \"%s\"", (*token).string);
                    return null_mut();
                }
                (*parsedline).masklen = (*parsedline).addrlen;
                pfree(str.cast());
            } else if (*parsedline).hostname.is_null() {
                /* Read the mask field. */
                pfree(str.cast());
                field = lnext((*tok_line).fields, field);
                if field.is_null() {
                    ereport!(
                        elevel,
                        errcode(ERRCODE_CONFIG_FILE_ERROR),
                        errmsg!("end-of-line before netmask specification"),
                        errhint!(
                            "Specify an address range in CIDR notation, or provide a separate netmask."
                        ),
                        errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
                    );
                    *err_msg = c"end-of-line before netmask specification".as_ptr() as *mut c_char;
                    return null_mut();
                }
                tokens = *lfirst(field) as *mut List;
                if (*tokens).length > 1 {
                    ereport!(
                        elevel,
                        errcode(ERRCODE_CONFIG_FILE_ERROR),
                        errmsg!("multiple values specified for netmask"),
                        errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
                    );
                    *err_msg = c"multiple values specified for netmask".as_ptr() as *mut c_char;
                    return null_mut();
                }
                token = *linitial(tokens) as *mut AuthToken;

                ret = pg_getaddrinfo_all(
                    (*token).string,
                    core::ptr::null(),
                    &raw const hints,
                    &raw mut gai_result,
                );
                if ret != 0 || gai_result.is_null() {
                    ereport!(
                        elevel,
                        errcode(ERRCODE_CONFIG_FILE_ERROR),
                        errmsg!(
                            "invalid IP mask \"%s\": %s",
                            (*token).string,
                            gai_strerror(ret)
                        ),
                        errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
                    );
                    *err_msg = psprintf!(
                        "invalid IP mask \"%s\": %s",
                        (*token).string,
                        gai_strerror(ret)
                    );
                    if !gai_result.is_null() {
                        pg_freeaddrinfo_all(hints.ai_family, gai_result);
                    }
                    return null_mut();
                }

                memcpy(
                    (&raw mut (*parsedline).mask).cast(),
                    (*gai_result).ai_addr.cast(),
                    (*gai_result).ai_addrlen as usize,
                );
                (*parsedline).masklen = (*gai_result).ai_addrlen as c_int;
                pg_freeaddrinfo_all(hints.ai_family, gai_result);

                if (*parsedline).addr.ss_family != (*parsedline).mask.ss_family {
                    ereport!(
                        elevel,
                        errcode(ERRCODE_CONFIG_FILE_ERROR),
                        errmsg!("IP address and mask do not match"),
                        errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
                    );
                    *err_msg = c"IP address and mask do not match".as_ptr() as *mut c_char;
                    return null_mut();
                }
            }
        }
    } /* != ctLocal */

    /* Get the authentication method */
    field = lnext((*tok_line).fields, field);
    if field.is_null() {
        ereport!(
            elevel,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("end-of-line before authentication method"),
            errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
        );
        *err_msg = c"end-of-line before authentication method".as_ptr() as *mut c_char;
        return null_mut();
    }
    tokens = *lfirst(field) as *mut List;
    if (*tokens).length > 1 {
        ereport!(
            elevel,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("multiple values specified for authentication type"),
            errhint!("Specify exactly one authentication type per line."),
            errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
        );
        *err_msg = c"multiple values specified for authentication type".as_ptr() as *mut c_char;
        return null_mut();
    }
    token = *linitial(tokens) as *mut AuthToken;

    unsupauth = null_mut();
    if strcmp((*token).string, c"trust".as_ptr()) == 0 {
        (*parsedline).auth_method = uaTrust;
    } else if strcmp((*token).string, c"ident".as_ptr()) == 0 {
        (*parsedline).auth_method = uaIdent;
    } else if strcmp((*token).string, c"peer".as_ptr()) == 0 {
        (*parsedline).auth_method = uaPeer;
    } else if strcmp((*token).string, c"password".as_ptr()) == 0 {
        (*parsedline).auth_method = uaPassword;
    } else if strcmp((*token).string, c"gss".as_ptr()) == 0 {
        #[cfg(ENABLE_GSS)]
        {
            (*parsedline).auth_method = uaGSS;
        }
        #[cfg(not(ENABLE_GSS))]
        {
            unsupauth = c"gss".as_ptr() as *mut c_char;
        }
    } else if strcmp((*token).string, c"sspi".as_ptr()) == 0 {
        #[cfg(ENABLE_SSPI)]
        {
            (*parsedline).auth_method = uaSSPI;
        }
        #[cfg(not(ENABLE_SSPI))]
        {
            unsupauth = c"sspi".as_ptr() as *mut c_char;
        }
    } else if strcmp((*token).string, c"reject".as_ptr()) == 0 {
        (*parsedline).auth_method = uaReject;
    } else if strcmp((*token).string, c"md5".as_ptr()) == 0 {
        (*parsedline).auth_method = uaMD5;
    } else if strcmp((*token).string, c"scram-sha-256".as_ptr()) == 0 {
        (*parsedline).auth_method = uaSCRAM;
    } else if strcmp((*token).string, c"pam".as_ptr()) == 0 {
        #[cfg(USE_PAM)]
        {
            (*parsedline).auth_method = uaPAM;
        }
        #[cfg(not(USE_PAM))]
        {
            unsupauth = c"pam".as_ptr() as *mut c_char;
        }
    } else if strcmp((*token).string, c"bsd".as_ptr()) == 0 {
        #[cfg(USE_BSD_AUTH)]
        {
            (*parsedline).auth_method = uaBSD;
        }
        #[cfg(not(USE_BSD_AUTH))]
        {
            unsupauth = c"bsd".as_ptr() as *mut c_char;
        }
    } else if strcmp((*token).string, c"ldap".as_ptr()) == 0 {
        #[cfg(USE_LDAP)]
        {
            (*parsedline).auth_method = uaLDAP;
        }
        #[cfg(not(USE_LDAP))]
        {
            unsupauth = c"ldap".as_ptr() as *mut c_char;
        }
    } else if strcmp((*token).string, c"cert".as_ptr()) == 0 {
        #[cfg(USE_SSL)]
        {
            (*parsedline).auth_method = uaCert;
        }
        #[cfg(not(USE_SSL))]
        {
            unsupauth = c"cert".as_ptr() as *mut c_char;
        }
    } else if strcmp((*token).string, c"oauth".as_ptr()) == 0 {
        (*parsedline).auth_method = uaOAuth;
    } else {
        ereport!(
            elevel,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("invalid authentication method \"%s\"", (*token).string),
            errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
        );
        *err_msg = psprintf!("invalid authentication method \"%s\"", (*token).string);
        return null_mut();
    }

    if !unsupauth.is_null() {
        ereport!(
            elevel,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!(
                "invalid authentication method \"%s\": not supported by this build",
                (*token).string
            ),
            errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
        );
        *err_msg = psprintf!(
            "invalid authentication method \"%s\": not supported by this build",
            (*token).string
        );
        return null_mut();
    }

    /*
     * XXX: When using ident on local connections, change it to peer, for
     * backwards compatibility.
     */
    if (*parsedline).conntype == ctLocal && (*parsedline).auth_method == uaIdent {
        (*parsedline).auth_method = uaPeer;
    }

    /* Invalid authentication combinations */
    if (*parsedline).conntype == ctLocal && (*parsedline).auth_method == uaGSS {
        ereport!(
            elevel,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("gssapi authentication is not supported on local sockets"),
            errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
        );
        *err_msg =
            c"gssapi authentication is not supported on local sockets".as_ptr() as *mut c_char;
        return null_mut();
    }

    if (*parsedline).conntype != ctLocal && (*parsedline).auth_method == uaPeer {
        ereport!(
            elevel,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("peer authentication is only supported on local sockets"),
            errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
        );
        *err_msg =
            c"peer authentication is only supported on local sockets".as_ptr() as *mut c_char;
        return null_mut();
    }

    /*
     * SSPI authentication can never be enabled on ctLocal connections,
     * because it's only supported on Windows, where ctLocal isn't supported.
     */

    if (*parsedline).conntype != ctHostSSL && (*parsedline).auth_method == uaCert {
        ereport!(
            elevel,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("cert authentication is only supported on hostssl connections"),
            errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
        );
        *err_msg =
            c"cert authentication is only supported on hostssl connections".as_ptr() as *mut c_char;
        return null_mut();
    }

    /*
     * For GSS and SSPI, set the default value of include_realm to true.
     * Having include_realm set to false is dangerous in multi-realm
     * situations and is generally considered bad practice.  We keep the
     * capability around for backwards compatibility, but we might want to
     * remove it at some point in the future.  Users who still need to strip
     * the realm off would be better served by using an appropriate regex in a
     * pg_ident.conf mapping.
     */
    if (*parsedline).auth_method == uaGSS || (*parsedline).auth_method == uaSSPI {
        (*parsedline).include_realm = true;
    }

    /*
     * For SSPI, include_realm defaults to the SAM-compatible domain (aka
     * NetBIOS name) and user names instead of the Kerberos principal name for
     * compatibility.
     */
    if (*parsedline).auth_method == uaSSPI {
        (*parsedline).compat_realm = true;
        (*parsedline).upn_username = false;
    }

    /* Parse remaining arguments */
    loop {
        field = lnext((*tok_line).fields, field);
        if field.is_null() {
            break;
        }
        tokens = *lfirst(field) as *mut List;
        foreach!(tokencell, tokens, {
            let mut val: *mut c_char;

            token = *lfirst(tokencell) as *mut AuthToken;

            str = pstrdup((*token).string);
            val = strchr(str, b'=' as c_int);
            if val.is_null() {
                /*
                 * Got something that's not a name=value pair.
                 */
                ereport!(
                    elevel,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!(
                        "authentication option not in name=value format: %s",
                        (*token).string
                    ),
                    errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
                );
                *err_msg = psprintf!(
                    "authentication option not in name=value format: %s",
                    (*token).string
                );
                return null_mut();
            }

            /* *val++ = '\0' */
            *val = b'\0' as c_char; /* str now holds "name", val holds "value" */
            val = val.add(1);
            if !parse_hba_auth_opt(str, val, parsedline, elevel, err_msg) {
                /* parse_hba_auth_opt already logged the error message */
                return null_mut();
            }
            pfree(str.cast());
        });
    }

    /*
     * Check if the selected authentication method has any mandatory arguments
     * that are not set.
     */
    if (*parsedline).auth_method == uaLDAP {
        #[cfg(not(HAVE_LDAP_INITIALIZE))]
        {
            /* Not mandatory for OpenLDAP, because it can use DNS SRV records */
            MANDATORY_AUTH_ARG!(
                (*parsedline).ldapserver,
                c"ldapserver".as_ptr(),
                c"ldap".as_ptr()
            );
        }

        /*
         * LDAP can operate in two modes: either with a direct bind, using
         * ldapprefix and ldapsuffix, or using a search+bind, using
         * ldapbasedn, ldapbinddn, ldapbindpasswd and one of
         * ldapsearchattribute or ldapsearchfilter.  Disallow mixing these
         * parameters.
         */
        if !(*parsedline).ldapprefix.is_null() || !(*parsedline).ldapsuffix.is_null() {
            if !(*parsedline).ldapbasedn.is_null()
                || !(*parsedline).ldapbinddn.is_null()
                || !(*parsedline).ldapbindpasswd.is_null()
                || !(*parsedline).ldapsearchattribute.is_null()
                || !(*parsedline).ldapsearchfilter.is_null()
            {
                ereport!(
                    elevel,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!("cannot mix options for simple bind and search+bind modes"),
                    errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
                );
                *err_msg = c"cannot mix options for simple bind and search+bind modes".as_ptr()
                    as *mut c_char;
                return null_mut();
            }
        } else if (*parsedline).ldapbasedn.is_null() {
            ereport!(
                elevel,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!(
                    "authentication method \"ldap\" requires argument \"ldapbasedn\", \"ldapprefix\", or \"ldapsuffix\" to be set"
                ),
                errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
            );
            *err_msg = c"authentication method \"ldap\" requires argument \"ldapbasedn\", \"ldapprefix\", or \"ldapsuffix\" to be set".as_ptr() as *mut c_char;
            return null_mut();
        }

        /*
         * When using search+bind, you can either use a simple attribute
         * (defaulting to "uid") or a fully custom search filter.  You can't
         * do both.
         */
        if !(*parsedline).ldapsearchattribute.is_null() && !(*parsedline).ldapsearchfilter.is_null()
        {
            ereport!(
                elevel,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!("cannot use ldapsearchattribute together with ldapsearchfilter"),
                errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
            );
            *err_msg = c"cannot use ldapsearchattribute together with ldapsearchfilter".as_ptr()
                as *mut c_char;
            return null_mut();
        }
    }

    /*
     * Enforce any parameters implied by other settings.
     */
    if (*parsedline).auth_method == uaCert {
        /*
         * For auth method cert, client certificate validation is mandatory,
         * and it implies the level of verify-full.
         */
        (*parsedline).clientcert = clientCertFull;
    }

    /*
     * Enforce proper configuration of OAuth authentication.
     */
    if (*parsedline).auth_method == uaOAuth {
        MANDATORY_AUTH_ARG!(
            (*parsedline).oauth_scope,
            c"scope".as_ptr(),
            c"oauth".as_ptr()
        );
        MANDATORY_AUTH_ARG!(
            (*parsedline).oauth_issuer,
            c"issuer".as_ptr(),
            c"oauth".as_ptr()
        );

        /* Ensure a validator library is set and permitted by the config. */
        if !check_oauth_validator(parsedline, elevel, err_msg) {
            return null_mut();
        }

        /*
         * Supplying a usermap combined with the option to skip usermapping is
         * nonsensical and indicates a configuration error.
         */
        if (*parsedline).oauth_skip_usermap && !(*parsedline).usermap.is_null() {
            ereport!(
                elevel,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                /* translator: strings are replaced with hba options */
                errmsg!(
                    "%s cannot be used in combination with %s",
                    c"map".as_ptr(),
                    c"delegate_ident_mapping".as_ptr()
                ),
                errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
            );
            *err_msg = c"map cannot be used in combination with delegate_ident_mapping".as_ptr()
                as *mut c_char;
            return null_mut();
        }
    }

    return parsedline;
}

/*
 * Parse one name-value pair as an authentication option into the given
 * HbaLine.  Return true if we successfully parse the option, false if we
 * encounter an error.  In the event of an error, also log a message at
 * ereport level elevel, and store a message string into *err_msg.
 */
#[allow(clippy::needless_bool_assign)] /* the C's if (strcmp(val, "1") == 0) x = true; else x = false; */
unsafe fn parse_hba_auth_opt(
    name: *mut c_char,
    val: *mut c_char,
    hbaline: *mut HbaLine,
    elevel: c_int,
    err_msg: *mut *mut c_char,
) -> bool {
    pg_func!(parse_hba_auth_opt);
    let line_num: c_int = (*hbaline).linenumber;
    let file_name: *mut c_char = (*hbaline).sourcefile;

    /*
     * #define INVALID_AUTH_OPTION(optname, validmethods) \
     * do { \
     *     ereport(elevel, \
     *             (errcode(ERRCODE_CONFIG_FILE_ERROR), \
     *              errmsg("authentication option \"%s\" is only valid for authentication methods %s", \
     *                     optname, _(validmethods)), \
     *              errcontext("line %d of configuration file \"%s\"", \
     *                     line_num, file_name))); \
     *     *err_msg = psprintf("authentication option \"%s\" is only valid for authentication methods %s", \
     *                         optname, validmethods); \
     *     return false; \
     * } while (0)
     */
    macro_rules! INVALID_AUTH_OPTION {
        ($optname:expr, $validmethods:expr) => {{
            ereport!(
                elevel,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                /* translator: the second %s is a list of auth methods */
                errmsg!(
                    "authentication option \"%s\" is only valid for authentication methods %s",
                    $optname,
                    gettext($validmethods)
                ),
                errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
            );
            *err_msg = psprintf!(
                "authentication option \"%s\" is only valid for authentication methods %s",
                $optname,
                $validmethods
            );
            return false;
        }};
    }

    /*
     * #define REQUIRE_AUTH_OPTION(methodval, optname, validmethods) \
     * do { \
     *     if (hbaline->auth_method != methodval) \
     *         INVALID_AUTH_OPTION(optname, validmethods); \
     * } while (0)
     */
    macro_rules! REQUIRE_AUTH_OPTION {
        ($methodval:expr, $optname:expr, $validmethods:expr) => {
            if (*hbaline).auth_method != $methodval {
                INVALID_AUTH_OPTION!($optname, $validmethods);
            }
        };
    }

    #[cfg(USE_LDAP)]
    {
        (*hbaline).ldapscope = LDAP_SCOPE_SUBTREE;
    }

    if strcmp(name, c"map".as_ptr()) == 0 {
        if (*hbaline).auth_method != uaIdent
            && (*hbaline).auth_method != uaPeer
            && (*hbaline).auth_method != uaGSS
            && (*hbaline).auth_method != uaSSPI
            && (*hbaline).auth_method != uaCert
            && (*hbaline).auth_method != uaOAuth
        {
            INVALID_AUTH_OPTION!(
                c"map".as_ptr(),
                c"ident, peer, gssapi, sspi, cert, and oauth".as_ptr() /* gettext_noop */
            );
        }
        (*hbaline).usermap = pstrdup(val);
    } else if strcmp(name, c"clientcert".as_ptr()) == 0 {
        if (*hbaline).conntype != ctHostSSL {
            ereport!(
                elevel,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!("clientcert can only be configured for \"hostssl\" rows"),
                errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
            );
            *err_msg =
                c"clientcert can only be configured for \"hostssl\" rows".as_ptr() as *mut c_char;
            return false;
        }

        if strcmp(val, c"verify-full".as_ptr()) == 0 {
            (*hbaline).clientcert = clientCertFull;
        } else if strcmp(val, c"verify-ca".as_ptr()) == 0 {
            if (*hbaline).auth_method == uaCert {
                ereport!(
                    elevel,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!(
                        "clientcert only accepts \"verify-full\" when using \"cert\" authentication"
                    ),
                    errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
                );
                *err_msg = c"clientcert can only be set to \"verify-full\" when using \"cert\" authentication".as_ptr() as *mut c_char;
                return false;
            }

            (*hbaline).clientcert = clientCertCA;
        } else {
            ereport!(
                elevel,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!("invalid value for clientcert: \"%s\"", val),
                errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
            );
            return false;
        }
    } else if strcmp(name, c"clientname".as_ptr()) == 0 {
        if (*hbaline).conntype != ctHostSSL {
            ereport!(
                elevel,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!("clientname can only be configured for \"hostssl\" rows"),
                errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
            );
            *err_msg =
                c"clientname can only be configured for \"hostssl\" rows".as_ptr() as *mut c_char;
            return false;
        }

        if strcmp(val, c"CN".as_ptr()) == 0 {
            (*hbaline).clientcertname = clientCertCN;
        } else if strcmp(val, c"DN".as_ptr()) == 0 {
            (*hbaline).clientcertname = clientCertDN;
        } else {
            ereport!(
                elevel,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!("invalid value for clientname: \"%s\"", val),
                errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
            );
            return false;
        }
    } else if strcmp(name, c"pamservice".as_ptr()) == 0 {
        REQUIRE_AUTH_OPTION!(uaPAM, c"pamservice".as_ptr(), c"pam".as_ptr());
        (*hbaline).pamservice = pstrdup(val);
    } else if strcmp(name, c"pam_use_hostname".as_ptr()) == 0 {
        REQUIRE_AUTH_OPTION!(uaPAM, c"pam_use_hostname".as_ptr(), c"pam".as_ptr());
        if strcmp(val, c"1".as_ptr()) == 0 {
            (*hbaline).pam_use_hostname = true;
        } else {
            (*hbaline).pam_use_hostname = false;
        }
    } else if strcmp(name, c"ldapurl".as_ptr()) == 0 {
        #[cfg(LDAP_API_FEATURE_X_OPENLDAP)]
        let mut urldata: *mut LDAPURLDesc = null_mut();
        #[cfg(LDAP_API_FEATURE_X_OPENLDAP)]
        let rc: c_int;

        REQUIRE_AUTH_OPTION!(uaLDAP, c"ldapurl".as_ptr(), c"ldap".as_ptr());
        #[cfg(LDAP_API_FEATURE_X_OPENLDAP)]
        {
            rc = ldap_url_parse(val, &raw mut urldata);
            if rc != LDAP_SUCCESS {
                ereport!(
                    elevel,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!(
                        "could not parse LDAP URL \"%s\": %s",
                        val,
                        ldap_err2string(rc)
                    )
                );
                *err_msg = psprintf!(
                    "could not parse LDAP URL \"%s\": %s",
                    val,
                    ldap_err2string(rc)
                );
                return false;
            }

            if strcmp((*urldata).lud_scheme, c"ldap".as_ptr()) != 0
                && strcmp((*urldata).lud_scheme, c"ldaps".as_ptr()) != 0
            {
                ereport!(
                    elevel,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!("unsupported LDAP URL scheme: %s", (*urldata).lud_scheme)
                );
                *err_msg = psprintf!("unsupported LDAP URL scheme: %s", (*urldata).lud_scheme);
                ldap_free_urldesc(urldata);
                return false;
            }

            if !(*urldata).lud_scheme.is_null() {
                (*hbaline).ldapscheme = pstrdup((*urldata).lud_scheme);
            }
            if !(*urldata).lud_host.is_null() {
                (*hbaline).ldapserver = pstrdup((*urldata).lud_host);
            }
            (*hbaline).ldapport = (*urldata).lud_port;
            if !(*urldata).lud_dn.is_null() {
                (*hbaline).ldapbasedn = pstrdup((*urldata).lud_dn);
            }

            if !(*urldata).lud_attrs.is_null() {
                (*hbaline).ldapsearchattribute = pstrdup(*(*urldata).lud_attrs); /* only use first one */
            }
            (*hbaline).ldapscope = (*urldata).lud_scope;
            if !(*urldata).lud_filter.is_null() {
                (*hbaline).ldapsearchfilter = pstrdup((*urldata).lud_filter);
            }
            ldap_free_urldesc(urldata);
        }
        /* not OpenLDAP */
        #[cfg(not(LDAP_API_FEATURE_X_OPENLDAP))]
        {
            ereport!(
                elevel,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("LDAP URLs not supported on this platform")
            );
            *err_msg = c"LDAP URLs not supported on this platform".as_ptr() as *mut c_char;
        } /* not OpenLDAP */
    } else if strcmp(name, c"ldaptls".as_ptr()) == 0 {
        REQUIRE_AUTH_OPTION!(uaLDAP, c"ldaptls".as_ptr(), c"ldap".as_ptr());
        if strcmp(val, c"1".as_ptr()) == 0 {
            (*hbaline).ldaptls = true;
        } else {
            (*hbaline).ldaptls = false;
        }
    } else if strcmp(name, c"ldapscheme".as_ptr()) == 0 {
        REQUIRE_AUTH_OPTION!(uaLDAP, c"ldapscheme".as_ptr(), c"ldap".as_ptr());
        if strcmp(val, c"ldap".as_ptr()) != 0 && strcmp(val, c"ldaps".as_ptr()) != 0 {
            ereport!(
                elevel,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!("invalid ldapscheme value: \"%s\"", val),
                errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
            );
        }
        (*hbaline).ldapscheme = pstrdup(val);
    } else if strcmp(name, c"ldapserver".as_ptr()) == 0 {
        REQUIRE_AUTH_OPTION!(uaLDAP, c"ldapserver".as_ptr(), c"ldap".as_ptr());
        (*hbaline).ldapserver = pstrdup(val);
    } else if strcmp(name, c"ldapport".as_ptr()) == 0 {
        REQUIRE_AUTH_OPTION!(uaLDAP, c"ldapport".as_ptr(), c"ldap".as_ptr());
        (*hbaline).ldapport = atoi(val);
        if (*hbaline).ldapport == 0 {
            ereport!(
                elevel,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!("invalid LDAP port number: \"%s\"", val),
                errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
            );
            *err_msg = psprintf!("invalid LDAP port number: \"%s\"", val);
            return false;
        }
    } else if strcmp(name, c"ldapbinddn".as_ptr()) == 0 {
        REQUIRE_AUTH_OPTION!(uaLDAP, c"ldapbinddn".as_ptr(), c"ldap".as_ptr());
        (*hbaline).ldapbinddn = pstrdup(val);
    } else if strcmp(name, c"ldapbindpasswd".as_ptr()) == 0 {
        REQUIRE_AUTH_OPTION!(uaLDAP, c"ldapbindpasswd".as_ptr(), c"ldap".as_ptr());
        (*hbaline).ldapbindpasswd = pstrdup(val);
    } else if strcmp(name, c"ldapsearchattribute".as_ptr()) == 0 {
        REQUIRE_AUTH_OPTION!(uaLDAP, c"ldapsearchattribute".as_ptr(), c"ldap".as_ptr());
        (*hbaline).ldapsearchattribute = pstrdup(val);
    } else if strcmp(name, c"ldapsearchfilter".as_ptr()) == 0 {
        REQUIRE_AUTH_OPTION!(uaLDAP, c"ldapsearchfilter".as_ptr(), c"ldap".as_ptr());
        (*hbaline).ldapsearchfilter = pstrdup(val);
    } else if strcmp(name, c"ldapbasedn".as_ptr()) == 0 {
        REQUIRE_AUTH_OPTION!(uaLDAP, c"ldapbasedn".as_ptr(), c"ldap".as_ptr());
        (*hbaline).ldapbasedn = pstrdup(val);
    } else if strcmp(name, c"ldapprefix".as_ptr()) == 0 {
        REQUIRE_AUTH_OPTION!(uaLDAP, c"ldapprefix".as_ptr(), c"ldap".as_ptr());
        (*hbaline).ldapprefix = pstrdup(val);
    } else if strcmp(name, c"ldapsuffix".as_ptr()) == 0 {
        REQUIRE_AUTH_OPTION!(uaLDAP, c"ldapsuffix".as_ptr(), c"ldap".as_ptr());
        (*hbaline).ldapsuffix = pstrdup(val);
    } else if strcmp(name, c"krb_realm".as_ptr()) == 0 {
        if (*hbaline).auth_method != uaGSS && (*hbaline).auth_method != uaSSPI {
            INVALID_AUTH_OPTION!(
                c"krb_realm".as_ptr(),
                c"gssapi and sspi".as_ptr() /* gettext_noop */
            );
        }
        (*hbaline).krb_realm = pstrdup(val);
    } else if strcmp(name, c"include_realm".as_ptr()) == 0 {
        if (*hbaline).auth_method != uaGSS && (*hbaline).auth_method != uaSSPI {
            INVALID_AUTH_OPTION!(
                c"include_realm".as_ptr(),
                c"gssapi and sspi".as_ptr() /* gettext_noop */
            );
        }
        if strcmp(val, c"1".as_ptr()) == 0 {
            (*hbaline).include_realm = true;
        } else {
            (*hbaline).include_realm = false;
        }
    } else if strcmp(name, c"compat_realm".as_ptr()) == 0 {
        if (*hbaline).auth_method != uaSSPI {
            INVALID_AUTH_OPTION!(
                c"compat_realm".as_ptr(),
                c"sspi".as_ptr() /* gettext_noop */
            );
        }
        if strcmp(val, c"1".as_ptr()) == 0 {
            (*hbaline).compat_realm = true;
        } else {
            (*hbaline).compat_realm = false;
        }
    } else if strcmp(name, c"upn_username".as_ptr()) == 0 {
        if (*hbaline).auth_method != uaSSPI {
            INVALID_AUTH_OPTION!(
                c"upn_username".as_ptr(),
                c"sspi".as_ptr() /* gettext_noop */
            );
        }
        if strcmp(val, c"1".as_ptr()) == 0 {
            (*hbaline).upn_username = true;
        } else {
            (*hbaline).upn_username = false;
        }
    } else if strcmp(name, c"issuer".as_ptr()) == 0 {
        REQUIRE_AUTH_OPTION!(uaOAuth, c"issuer".as_ptr(), c"oauth".as_ptr());
        (*hbaline).oauth_issuer = pstrdup(val);
    } else if strcmp(name, c"scope".as_ptr()) == 0 {
        REQUIRE_AUTH_OPTION!(uaOAuth, c"scope".as_ptr(), c"oauth".as_ptr());
        (*hbaline).oauth_scope = pstrdup(val);
    } else if strcmp(name, c"validator".as_ptr()) == 0 {
        REQUIRE_AUTH_OPTION!(uaOAuth, c"validator".as_ptr(), c"oauth".as_ptr());
        (*hbaline).oauth_validator = pstrdup(val);
    } else if strncmp(name, c"validator.".as_ptr(), strlen(c"validator.".as_ptr())) == 0 {
        let key: *const c_char = name.add(strlen(c"validator.".as_ptr()));

        REQUIRE_AUTH_OPTION!(uaOAuth, name, c"oauth".as_ptr());

        /*
         * Validator modules may register their own per-HBA-line options.
         * Unfortunately, since we don't want to require these modules to be
         * loaded into the postmaster, we don't know if the options are valid
         * yet and must store them for later. Perform only a basic syntax
         * check here.
         */
        if !valid_oauth_hba_option_name(key) {
            ereport!(
                elevel,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!("invalid OAuth validator option name: \"%s\"", name),
                errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
            );
            return false;
        }

        (*hbaline).oauth_opt_keys = lappend((*hbaline).oauth_opt_keys, pstrdup(key).cast());
        (*hbaline).oauth_opt_vals = lappend((*hbaline).oauth_opt_vals, pstrdup(val).cast());
    } else if strcmp(name, c"delegate_ident_mapping".as_ptr()) == 0 {
        REQUIRE_AUTH_OPTION!(
            uaOAuth,
            c"delegate_ident_mapping".as_ptr(),
            c"oauth".as_ptr()
        );
        if strcmp(val, c"1".as_ptr()) == 0 {
            (*hbaline).oauth_skip_usermap = true;
        } else {
            (*hbaline).oauth_skip_usermap = false;
        }
    } else {
        ereport!(
            elevel,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("unrecognized authentication option name: \"%s\"", name),
            errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
        );
        *err_msg = psprintf!("unrecognized authentication option name: \"%s\"", name);
        return false;
    }
    return true;
}

/*
 *	Scan the pre-parsed hba file, looking for a match to the port's connection
 *	request.
 */
unsafe fn check_hba(port: *mut Port) {
    let roleid: Oid;
    let mut line: *mut ListCell;
    let mut hba: *mut HbaLine;

    /* Get the target role's OID.  Note we do not error out for bad role. */
    roleid = get_role_oid((*port).user_name, true);

    foreach!(line, parsed_hba_lines, {
        hba = *lfirst(line) as *mut HbaLine;

        /* Check connection type */
        if (*hba).conntype == ctLocal {
            if (*port).raddr.addr.ss_family as c_int != AF_UNIX {
                continue;
            }
        } else {
            if (*port).raddr.addr.ss_family as c_int == AF_UNIX {
                continue;
            }

            /* Check SSL state */
            if (*port).ssl_in_use {
                /* Connection is SSL, match both "host" and "hostssl" */
                if (*hba).conntype == ctHostNoSSL {
                    continue;
                }
            } else {
                /* Connection is not SSL, match both "host" and "hostnossl" */
                if (*hba).conntype == ctHostSSL {
                    continue;
                }
            }

            /* Check GSSAPI state */
            #[cfg(ENABLE_GSS)]
            {
                if !(*port).gss.is_null() && (*(*port).gss).enc && (*hba).conntype == ctHostNoGSS {
                    continue;
                } else if !(!(*port).gss.is_null() && (*(*port).gss).enc)
                    && (*hba).conntype == ctHostGSS
                {
                    continue;
                }
            }
            #[cfg(not(ENABLE_GSS))]
            {
                if (*hba).conntype == ctHostGSS {
                    continue;
                }
            }

            /* Check IP address */
            match (*hba).ip_cmp_method {
                ipCmpMask => {
                    if !(*hba).hostname.is_null() {
                        if !check_hostname(port, (*hba).hostname) {
                            continue;
                        }
                    } else {
                        if !check_ip(
                            &raw mut (*port).raddr,
                            (&raw mut (*hba).addr) as *mut sockaddr,
                            (&raw mut (*hba).mask) as *mut sockaddr,
                        ) {
                            continue;
                        }
                    }
                }
                ipCmpAll => {}
                ipCmpSameHost | ipCmpSameNet => {
                    if !check_same_host_or_net(&raw mut (*port).raddr, (*hba).ip_cmp_method) {
                        continue;
                    }
                }
                _ => {
                    /* shouldn't get here, but deem it no-match if so */
                    continue;
                }
            }
        } /* != ctLocal */

        /* Check database and role */
        if !check_db(
            (*port).database_name,
            (*port).user_name,
            roleid,
            (*hba).databases,
        ) {
            continue;
        }

        if !check_role((*port).user_name, roleid, (*hba).roles, false) {
            continue;
        }

        /* Found a record that matched! */
        (*port).hba = hba;
        return;
    });

    /* If no matching entry was found, then implicitly reject. */
    hba = palloc0_object::<HbaLine>();
    (*hba).auth_method = uaImplicitReject;
    (*port).hba = hba;
}

/*
 * Read the config file and create a List of HbaLine records for the contents.
 *
 * The configuration is read into a temporary list, and if any parse error
 * occurs the old list is kept in place and false is returned.  Only if the
 * whole file parses OK is the list replaced, and the function returns true.
 *
 * On a false result, caller will take care of reporting a FATAL error in case
 * this is the initial startup.  If it happens on reload, we just keep running
 * with the old data.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn load_hba() -> bool {
    pg_func!(load_hba);
    let file: *mut FILE;
    let mut hba_lines: *mut List = NIL;
    let mut line: *mut ListCell;
    let mut new_parsed_lines: *mut List = NIL;
    let mut ok: bool = true;
    let oldcxt: MemoryContext;
    let hbacxt: MemoryContext;

    file = open_auth_file(HbaFileName, LOG, 0, null_mut());
    if file.is_null() {
        /* error already logged */
        return false;
    }

    tokenize_auth_file(HbaFileName, file, &raw mut hba_lines, LOG, 0);

    /* Now parse all the lines */
    Assert!(!PostmasterContext.is_null());
    hbacxt = AllocSetContextCreate(
        PostmasterContext,
        c"hba parser context",
        /* ALLOCSET_SMALL_SIZES */
        ALLOCSET_SMALL_MINSIZE as Size,
        ALLOCSET_SMALL_INITSIZE as Size,
        ALLOCSET_SMALL_MAXSIZE as Size,
    );
    oldcxt = MemoryContextSwitchTo(hbacxt);
    foreach!(line, hba_lines, {
        let tok_line: *mut TokenizedAuthLine = *lfirst(line) as *mut TokenizedAuthLine;
        let newline: *mut HbaLine;

        /* don't parse lines that already have errors */
        if !(*tok_line).err_msg.is_null() {
            ok = false;
            continue;
        }

        newline = parse_hba_line(tok_line, LOG);
        if newline.is_null() {
            /* Parse error; remember there's trouble */
            ok = false;

            /*
             * Keep parsing the rest of the file so we can report errors on
             * more than the first line.  Error has already been logged, no
             * need for more chatter here.
             */
            continue;
        }

        new_parsed_lines = lappend(new_parsed_lines, newline.cast());
    });

    /*
     * A valid HBA file must have at least one entry; else there's no way to
     * connect to the postmaster.  But only complain about this if we didn't
     * already have parsing errors.
     */
    if ok && new_parsed_lines == NIL {
        ereport!(
            LOG,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("configuration file \"%s\" contains no entries", HbaFileName)
        );
        ok = false;
    }

    /* Free tokenizer memory */
    free_auth_file(file, 0);
    MemoryContextSwitchTo(oldcxt);

    if !ok {
        /*
         * File contained one or more errors, so bail out. MemoryContextDelete
         * is enough to clean up everything, including regexes.
         */
        MemoryContextDelete(hbacxt);
        return false;
    }

    /* Loaded new file successfully, replace the one we use */
    if !parsed_hba_context.is_null() {
        MemoryContextDelete(parsed_hba_context);
    }
    parsed_hba_context = hbacxt;
    parsed_hba_lines = new_parsed_lines;

    return true;
}

/*
 * Parse one tokenised line from the ident config file and store the result in
 * an IdentLine structure.
 *
 * If parsing fails, log a message at ereport level elevel, store an error
 * string in tok_line->err_msg and return NULL.
 *
 * If ident_user is a regular expression (ie. begins with a slash), it is
 * compiled and stored in IdentLine structure.
 *
 * Note: this function leaks memory when an error occurs.  Caller is expected
 * to have set a memory context that will be reset if this function returns
 * NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parse_ident_line(
    tok_line: *mut TokenizedAuthLine,
    elevel: c_int,
) -> *mut IdentLine {
    pg_func!(parse_ident_line);
    let line_num: c_int = (*tok_line).line_num;
    let file_name: *mut c_char = (*tok_line).file_name;
    let err_msg: *mut *mut c_char = &raw mut (*tok_line).err_msg;
    let mut field: *mut ListCell;
    let mut tokens: *mut List;
    let mut token: *mut AuthToken;
    let parsedline: *mut IdentLine;

    /*
     * #define IDENT_FIELD_ABSENT(field) \
     * do { \
     *     if (!field) { \
     *         ereport(elevel, ...); \
     *         *err_msg = pstrdup("missing entry at end of line"); \
     *         return NULL; \
     *     } \
     * } while (0)
     */
    macro_rules! IDENT_FIELD_ABSENT {
        ($field:expr) => {
            if ($field).is_null() {
                ereport!(
                    elevel,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!("missing entry at end of line"),
                    errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
                );
                *err_msg = pstrdup(c"missing entry at end of line".as_ptr());
                return null_mut();
            }
        };
    }

    /*
     * #define IDENT_MULTI_VALUE(tokens) \
     * do { \
     *     if (tokens->length > 1) { \
     *         ereport(elevel, ...); \
     *         *err_msg = pstrdup("multiple values in ident field"); \
     *         return NULL; \
     *     } \
     * } while (0)
     */
    macro_rules! IDENT_MULTI_VALUE {
        ($tokens:expr) => {
            if (*$tokens).length > 1 {
                ereport!(
                    elevel,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!("multiple values in ident field"),
                    errcontext!("line %d of configuration file \"%s\"", line_num, file_name)
                );
                *err_msg = pstrdup(c"multiple values in ident field".as_ptr());
                return null_mut();
            }
        };
    }

    Assert!((*tok_line).fields != NIL);
    field = list_head((*tok_line).fields);

    parsedline = palloc0_object::<IdentLine>();
    (*parsedline).linenumber = line_num;

    /* Get the map token (must exist) */
    tokens = *lfirst(field) as *mut List;
    IDENT_MULTI_VALUE!(tokens);
    token = *linitial(tokens) as *mut AuthToken;
    (*parsedline).usermap = pstrdup((*token).string);

    /* Get the ident user token */
    field = lnext((*tok_line).fields, field);
    IDENT_FIELD_ABSENT!(field);
    tokens = *lfirst(field) as *mut List;
    IDENT_MULTI_VALUE!(tokens);
    token = *linitial(tokens) as *mut AuthToken;

    /* Copy the ident user token */
    (*parsedline).system_user = copy_auth_token(token);

    /* Get the PG rolename token */
    field = lnext((*tok_line).fields, field);
    IDENT_FIELD_ABSENT!(field);
    tokens = *lfirst(field) as *mut List;
    IDENT_MULTI_VALUE!(tokens);
    token = *linitial(tokens) as *mut AuthToken;
    (*parsedline).pg_user = copy_auth_token(token);

    /*
     * Now that the field validation is done, compile a regex from the user
     * tokens, if necessary.
     */
    if regcomp_auth_token(
        (*parsedline).system_user,
        file_name,
        line_num,
        err_msg,
        elevel,
    ) != 0
    {
        /* err_msg includes the error to report */
        return null_mut();
    }

    if regcomp_auth_token((*parsedline).pg_user, file_name, line_num, err_msg, elevel) != 0 {
        /* err_msg includes the error to report */
        return null_mut();
    }

    return parsedline;
}

/*
 *	Process one line from the parsed ident config lines.
 *
 *	Compare input parsed ident line to the needed map, pg_user and system_user.
 *	*found_p and *error_p are set according to our results.
 */
unsafe fn check_ident_usermap(
    identLine: *mut IdentLine,
    usermap_name: *const c_char,
    pg_user: *const c_char,
    system_user: *const c_char,
    case_insensitive: bool,
    found_p: *mut bool,
    error_p: *mut bool,
) {
    pg_func!(check_ident_usermap);
    let roleid: Oid;

    *found_p = false;
    *error_p = false;

    if strcmp((*identLine).usermap, usermap_name) != 0 {
        /* Line does not match the map name we're looking for, so just abort */
        return;
    }

    /* Get the target role's OID.  Note we do not error out for bad role. */
    roleid = get_role_oid(pg_user, true);

    /* Match? */
    if token_has_regexp((*identLine).system_user) {
        /*
         * Process the system username as a regular expression that returns
         * exactly one match. This is replaced for \1 in the database username
         * string, if present.
         */
        let r: c_int;
        /* uninitialized in the C */
        let mut matches: [regmatch_t; 2] = [regmatch_t { rm_so: 0, rm_eo: 0 }; 2];
        let mut ofs: *mut c_char;
        let expanded_pg_user_token: *mut AuthToken;
        let mut created_temporary_token: bool = false;

        r = regexec_auth_token(
            system_user,
            (*identLine).system_user,
            2,
            matches.as_mut_ptr(),
        );
        if r != 0 {
            /* uninitialized in the C */
            let mut errstr: [c_char; 100] = [0; 100];

            if r != REG_NOMATCH {
                /* REG_NOMATCH is not an error, everything else is */
                pg_regerror(
                    r,
                    (*(*identLine).system_user).regex,
                    errstr.as_mut_ptr(),
                    size_of::<[c_char; 100]>(),
                );
                ereport!(
                    LOG,
                    errcode(ERRCODE_INVALID_REGULAR_EXPRESSION),
                    errmsg!(
                        "regular expression match for \"%s\" failed: %s",
                        (*(*identLine).system_user).string.add(1),
                        errstr.as_ptr()
                    )
                );
                *error_p = true;
            }
            return;
        }

        /*
         * Replace \1 with the first captured group unless the field already
         * has some special meaning, like a group membership or a regexp-based
         * check.
         */
        if !token_is_member_check((*identLine).pg_user)
            && !token_has_regexp((*identLine).pg_user)
            && {
                ofs = strstr((*(*identLine).pg_user).string, c"\\1".as_ptr());
                !ofs.is_null()
            }
        {
            let repl_str: *const c_char;
            let repl_len: usize;
            let mut old_pg_user: *mut c_char;
            let mut expanded_pg_user: *mut c_char;
            let mut offset: usize;

            /* substitution of the first argument requested */
            if matches[1].rm_so < 0 {
                ereport!(
                    LOG,
                    errcode(ERRCODE_INVALID_REGULAR_EXPRESSION),
                    errmsg!(
                        "regular expression \"%s\" has no subexpressions as requested by backreference in \"%s\"",
                        (*(*identLine).system_user).string.add(1),
                        (*(*identLine).pg_user).string
                    )
                );
                *error_p = true;
                return;
            }
            repl_str = system_user.offset(matches[1].rm_so as isize);
            repl_len = matches[1].rm_eo.wrapping_sub(matches[1].rm_so) as usize;

            /*
             * It's allowed to have more than one \1 in the string, and we'll
             * replace them all.  But that's pretty unusual so we optimize on
             * the assumption of only one occurrence, which motivates doing
             * repeated replacements instead of making two passes over the
             * string to determine the final length right away.
             */
            old_pg_user = (*(*identLine).pg_user).string;
            loop {
                /*
                 * length: current length minus length of \1 plus length of
                 * replacement plus null terminator
                 */
                expanded_pg_user = palloc(
                    strlen(old_pg_user)
                        .wrapping_sub(2)
                        .wrapping_add(repl_len)
                        .wrapping_add(1),
                ) as *mut c_char;
                /* ofs points into the old_pg_user string at this point */
                offset = ofs.offset_from(old_pg_user) as usize;
                memcpy(expanded_pg_user.cast(), old_pg_user.cast(), offset);
                memcpy(
                    expanded_pg_user.add(offset).cast(),
                    repl_str.cast(),
                    repl_len,
                );
                strcpy(expanded_pg_user.add(offset).add(repl_len), ofs.add(2));
                if old_pg_user != (*(*identLine).pg_user).string {
                    pfree(old_pg_user.cast());
                }
                old_pg_user = expanded_pg_user;
                ofs = strstr(old_pg_user.add(offset).add(repl_len), c"\\1".as_ptr());
                if ofs.is_null() {
                    break;
                }
            }

            /*
             * Mark the token as quoted, so it will only be compared literally
             * and not for some special meaning, such as "all" or a group
             * membership check.
             */
            expanded_pg_user_token = make_auth_token(expanded_pg_user, true);
            created_temporary_token = true;
            pfree(expanded_pg_user.cast());
        } else {
            expanded_pg_user_token = (*identLine).pg_user;
        }

        /* check the Postgres user */
        *found_p = check_role(
            pg_user,
            roleid,
            list_make1(expanded_pg_user_token),
            case_insensitive,
        );

        if created_temporary_token {
            free_auth_token(expanded_pg_user_token);
        }

        return;
    } else {
        /*
         * Not a regular expression, so make a complete match.  If the system
         * user does not match, just leave.
         */
        if case_insensitive {
            if !token_matches_insensitive((*identLine).system_user, system_user) {
                return;
            }
        } else {
            if !token_matches((*identLine).system_user, system_user) {
                return;
            }
        }

        /* check the Postgres user */
        *found_p = check_role(
            pg_user,
            roleid,
            list_make1((*identLine).pg_user),
            case_insensitive,
        );
    }
}

/*
 *	Scan the (pre-parsed) ident usermap file line by line, looking for a match
 *
 *	See if the system user with ident username "system_user" is allowed to act as
 *	Postgres user "pg_user" according to usermap "usermap_name".
 *
 *	Special case: Usermap NULL, equivalent to what was previously called
 *	"sameuser" or "samerole", means don't look in the usermap file.
 *	That's an implied map wherein "pg_user" must be identical to
 *	"system_user" in order to be authorized.
 *
 *	Iff authorized, return STATUS_OK, otherwise return STATUS_ERROR.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_usermap(
    usermap_name: *const c_char,
    pg_user: *const c_char,
    system_user: *const c_char,
    case_insensitive: bool,
) -> c_int {
    pg_func!(check_usermap);
    let mut found_entry: bool = false;
    let mut error: bool = false;

    if usermap_name.is_null() || *usermap_name == b'\0' as c_char {
        if case_insensitive {
            if pg_strcasecmp(pg_user, system_user) == 0 {
                return STATUS_OK;
            }
        } else {
            if strcmp(pg_user, system_user) == 0 {
                return STATUS_OK;
            }
        }
        ereport!(
            LOG,
            errmsg!(
                "provided user name (%s) and authenticated user name (%s) do not match",
                pg_user,
                system_user
            )
        );
        return STATUS_ERROR;
    } else {
        let mut line_cell: *mut ListCell;

        foreach!(line_cell, parsed_ident_lines, {
            check_ident_usermap(
                *lfirst(line_cell) as *mut IdentLine,
                usermap_name,
                pg_user,
                system_user,
                case_insensitive,
                &raw mut found_entry,
                &raw mut error,
            );
            if found_entry || error {
                break;
            }
        });
    }
    if !found_entry && !error {
        ereport!(
            LOG,
            errmsg!(
                "no match in usermap \"%s\" for user \"%s\" authenticated as \"%s\"",
                usermap_name,
                pg_user,
                system_user
            )
        );
    }
    return if found_entry { STATUS_OK } else { STATUS_ERROR };
}

/*
 * Read the ident config file and create a List of IdentLine records for
 * the contents.
 *
 * This works the same as load_hba(), but for the user config file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn load_ident() -> bool {
    let file: *mut FILE;
    let mut ident_lines: *mut List = NIL;
    let mut line_cell: *mut ListCell;
    let mut new_parsed_lines: *mut List = NIL;
    let mut ok: bool = true;
    let oldcxt: MemoryContext;
    let ident_context: MemoryContext;
    let mut newline: *mut IdentLine;

    /* not FATAL ... we just won't do any special ident maps */
    file = open_auth_file(IdentFileName, LOG, 0, null_mut());
    if file.is_null() {
        /* error already logged */
        return false;
    }

    tokenize_auth_file(IdentFileName, file, &raw mut ident_lines, LOG, 0);

    /* Now parse all the lines */
    Assert!(!PostmasterContext.is_null());
    ident_context = AllocSetContextCreate(
        PostmasterContext,
        c"ident parser context",
        /* ALLOCSET_SMALL_SIZES */
        ALLOCSET_SMALL_MINSIZE as Size,
        ALLOCSET_SMALL_INITSIZE as Size,
        ALLOCSET_SMALL_MAXSIZE as Size,
    );
    oldcxt = MemoryContextSwitchTo(ident_context);
    foreach!(line_cell, ident_lines, {
        let tok_line: *mut TokenizedAuthLine = *lfirst(line_cell) as *mut TokenizedAuthLine;

        /* don't parse lines that already have errors */
        if !(*tok_line).err_msg.is_null() {
            ok = false;
            continue;
        }

        newline = parse_ident_line(tok_line, LOG);
        if newline.is_null() {
            /* Parse error; remember there's trouble */
            ok = false;

            /*
             * Keep parsing the rest of the file so we can report errors on
             * more than the first line.  Error has already been logged, no
             * need for more chatter here.
             */
            continue;
        }

        new_parsed_lines = lappend(new_parsed_lines, newline.cast());
    });

    /* Free tokenizer memory */
    free_auth_file(file, 0);
    MemoryContextSwitchTo(oldcxt);

    if !ok {
        /*
         * File contained one or more errors, so bail out. MemoryContextDelete
         * is enough to clean up everything, including regexes.
         */
        MemoryContextDelete(ident_context);
        return false;
    }

    /* Loaded new file successfully, replace the one we use */
    if !parsed_ident_context.is_null() {
        MemoryContextDelete(parsed_ident_context);
    }

    parsed_ident_context = ident_context;
    parsed_ident_lines = new_parsed_lines;

    return true;
}

/*
 *	Determine what authentication method should be used when accessing database
 *	"database" from frontend "raddr", user "user".  Return the method and
 *	an optional argument (stored in fields of *port), and STATUS_OK.
 *
 *	If the file does not contain any entry matching the request, we return
 *	method = uaImplicitReject.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hba_getauthmethod(port: *mut Port) {
    check_hba(port);
}

/*
 * Return the name of the auth method in use ("gss", "md5", "trust", etc.).
 *
 * The return value is statically allocated (see the UserAuthName array) and
 * should not be freed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hba_authname(auth_method: UserAuth) -> *const c_char {
    /* UserAuthName[auth_method]: not checked, as in the C */
    return (*UserAuthName.as_ptr().add(auth_method as usize)).as_ptr();
}
