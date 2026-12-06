/*-------------------------------------------------------------------------
 *
 * pl_scanner.c
 *	  lexical scanning for PL/pgSQL
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/pl/plpgsql/src/pl_scanner.c
 *
 * Ported from pl_scanner.c.
 *
 * Port notes.
 *
 * pl_gram.c, which bison generates from pl_gram.y and which stays C, calls
 * the exported functions here by their C names inside the module; they
 * keep plpgsql.h's types, YYSTYPE being pl_gram.h's union as the crate's
 * bindings have it (plpgsql.rs), and YYLTYPE plpgsql.h's int.  The
 * TokenAuxData and plpgsql_yy_extra_type structs are the C's, with
 * compile-time size and offset checks taken from the C compiler at the
 * end of the file.
 *
 * Every TokenAuxData local is uninitialized in the C, and zeroed here: the
 * core lexer writes only its own member of the union, and the whole
 * struct is then copied (to the pushback stack, to *yylvalp), which in
 * Rust must not read uninitialized bytes.  The C copies indeterminate
 * bytes there that nothing reads.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::zeroed;

use pg_sys::*;

use crate::plpgsql::*;
use crate::plpgsql::{TEXTDOMAIN, YYSTYPE, elog, ereport, pg_check_decl, yytokentype};

pg_check_decl!(plpgsql_yylex(_, _, _));
pg_check_decl!(plpgsql_token_length(_));
pg_check_decl!(plpgsql_push_back_token(_, _, _, _));
pg_check_decl!(plpgsql_token_is_unreserved_keyword(_));
pg_check_decl!(plpgsql_append_source_text(_, _, _, _));
pg_check_decl!(plpgsql_peek(_));
pg_check_decl!(plpgsql_peek2(_, _, _, _, _));
pg_check_decl!(plpgsql_scanner_errposition(_, _));
pg_check_decl!(plpgsql_yyerror(_, _, _, _));
pg_check_decl!(plpgsql_location_to_lineno(_, _));
pg_check_decl!(plpgsql_latest_lineno(_));
pg_check_decl!(plpgsql_scanner_init(_));
pg_check_decl!(plpgsql_scanner_finish(_));

/* Klugy flag to tell scanner how to look up identifiers */
#[unsafe(no_mangle)]
pub static mut plpgsql_IdentifierLookup: IdentifierLookup = IDENTIFIER_LOOKUP_NORMAL;

/*
 * A word about keywords:
 *
 * We keep reserved and unreserved keywords in separate headers.  Be careful
 * not to put the same word in both headers.  Also be sure that pl_gram.y's
 * unreserved_keyword production agrees with the unreserved header.  The
 * reserved keywords are passed to the core scanner, so they will be
 * recognized before (and instead of) any variable name.  Unreserved words
 * are checked for separately, usually after determining that the identifier
 * isn't a known variable name.  If plpgsql_IdentifierLookup is DECLARE then
 * no variable names will be recognized, so the unreserved words always work.
 * (Note in particular that this helps us avoid reserving keywords that are
 * only needed in DECLARE sections.)
 *
 * In certain contexts it is desirable to prefer recognizing an unreserved
 * keyword over recognizing a variable name.  In particular, at the start
 * of a statement we should prefer unreserved keywords unless the statement
 * looks like an assignment (i.e., first token is followed by ':=' or '[').
 * This rule allows most statement-introducing keywords to be kept unreserved.
 * (We still have to reserve initial keywords that might follow a block
 * label, unfortunately, since the method used to determine if we are at
 * start of statement doesn't recognize such cases.  We'd also have to
 * reserve any keyword that could legitimately be followed by ':=' or '['.)
 * Some additional cases are handled in pl_gram.y using tok_is_keyword().
 *
 * We try to avoid reserving more keywords than we have to; but there's
 * little point in not reserving a word if it's reserved in the core grammar.
 * Currently, the following words are reserved here but not in the core:
 * BEGIN BY DECLARE FOREACH IF LOOP WHILE
 */

/* ScanKeywordList lookup data for PL/pgSQL keywords */
/* #include "pl_reserved_kwlist_d.h" */
pg_sys::include_from_build_dir!("src/pl/plpgsql/src/pl_reserved_kwlist_d.rs");
/* #include "pl_unreserved_kwlist_d.h" */
pg_sys::include_from_build_dir!("src/pl/plpgsql/src/pl_unreserved_kwlist_d.rs");

/* Token codes for PL/pgSQL keywords */
/* #define PG_KEYWORD(kwname, value) value, */
macro_rules! PG_KEYWORD {
    ($kwname:literal, $value:ident) => {
        yytokentype::$value as uint16
    };
}

/*
 * The C's arrays take their length from the lines of the keyword headers;
 * the generator counted the same lines.
 */
static ReservedPLKeywordTokens: [uint16; RESERVEDPLKEYWORDS_NUM_KEYWORDS as usize] =
    /* #include "pl_reserved_kwlist.h" */
    pl_reserved_kwlist!(PG_KEYWORD);

static UnreservedPLKeywordTokens: [uint16; UNRESERVEDPLKEYWORDS_NUM_KEYWORDS as usize] =
    /* #include "pl_unreserved_kwlist.h" */
    pl_unreserved_kwlist!(PG_KEYWORD);

/* #undef PG_KEYWORD */

/*
 * This macro must recognize all tokens that can immediately precede a
 * PL/pgSQL executable statement (that is, proc_sect or proc_stmt in the
 * grammar).  Fortunately, there are not very many, so hard-coding in this
 * fashion seems sufficient.
 */
/*
 * #define AT_STMT_START(prev_token) \
 *	((prev_token) == ';' || \
 *	 (prev_token) == K_BEGIN || \
 *	 (prev_token) == K_THEN || \
 *	 (prev_token) == K_ELSE || \
 *	 (prev_token) == K_LOOP)
 */
fn AT_STMT_START(prev_token: c_int) -> bool {
    prev_token == b';' as c_int
        || prev_token == yytokentype::K_BEGIN as c_int
        || prev_token == yytokentype::K_THEN as c_int
        || prev_token == yytokentype::K_ELSE as c_int
        || prev_token == yytokentype::K_LOOP as c_int
}

/* Auxiliary data about a token (other than the token type) */
#[repr(C)]
#[derive(Clone, Copy)]
struct TokenAuxData {
    lval: YYSTYPE, /* semantic information */
    lloc: c_int,   /* YYLTYPE: offset in scanbuf */
    leng: c_int,   /* length in bytes */
}

/* #define MAX_PUSHBACKS 4 */
const MAX_PUSHBACKS: c_int = 4;

/*
 * Scanner working state.
 */
#[repr(C)]
struct plpgsql_yy_extra_type {
    /* The stuff the core lexer needs */
    core_yy_extra: core_yy_extra_type,

    /* The original input string */
    scanorig: *const c_char,

    /*
     * Current token's length (corresponds to plpgsql_yylval and
     * plpgsql_yylloc)
     */
    plpgsql_yyleng: c_int,

    /* Current token's code (corresponds to plpgsql_yylval and plpgsql_yylloc) */
    plpgsql_yytoken: c_int,

    /* Token pushback stack */
    num_pushbacks: c_int,
    pushback_token: [c_int; MAX_PUSHBACKS as usize],
    pushback_auxdata: [TokenAuxData; MAX_PUSHBACKS as usize],

    /* State for plpgsql_location_to_lineno() */
    cur_line_start: *const c_char,
    cur_line_end: *const c_char,
    cur_line_num: c_int,
}

/* Internal functions: internal_yylex, push_back_token, location_lineno_init */

/*
 * This is normally provided by the generated flex code, but we don't have
 * that here, so we make a minimal version ourselves.
 */
#[repr(C)]
struct yyguts_t {
    yyextra_r: *mut plpgsql_yy_extra_type,
}

/* see scan.l */
/*
 * #undef yyextra
 * #define yyextra (((struct yyguts_t *) yyscanner)->yyextra_r)
 */
#[inline(always)]
unsafe fn yyextra(yyscanner: yyscan_t) -> *mut plpgsql_yy_extra_type {
    (*(yyscanner as *mut yyguts_t)).yyextra_r
}

/*
 * This is the yylex routine called from the PL/pgSQL grammar.
 * It is a wrapper around the core lexer, with the ability to recognize
 * PL/pgSQL variables and return them as special T_DATUM tokens.  If a
 * word or compound word does not match any variable name, or if matching
 * is turned off by plpgsql_IdentifierLookup, it is returned as
 * T_WORD or T_CWORD respectively, or as an unreserved keyword if it
 * matches one of those.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_yylex(
    yylvalp: *mut YYSTYPE,
    yyllocp: *mut c_int,
    yyscanner: yyscan_t,
) -> c_int {
    let mut tok1: c_int;
    let mut aux1: TokenAuxData = zeroed(); /* uninitialized in the C */
    let kwnum: c_int;

    tok1 = internal_yylex(&raw mut aux1, yyscanner);
    if tok1 == yytokentype::IDENT as c_int || tok1 == yytokentype::PARAM as c_int {
        let tok2: c_int;
        let mut aux2: TokenAuxData = zeroed(); /* uninitialized in the C */

        tok2 = internal_yylex(&raw mut aux2, yyscanner);
        if tok2 == b'.' as c_int {
            let tok3: c_int;
            let mut aux3: TokenAuxData = zeroed(); /* uninitialized in the C */

            tok3 = internal_yylex(&raw mut aux3, yyscanner);
            if tok3 == yytokentype::IDENT as c_int {
                let tok4: c_int;
                let mut aux4: TokenAuxData = zeroed(); /* uninitialized in the C */

                tok4 = internal_yylex(&raw mut aux4, yyscanner);
                if tok4 == b'.' as c_int {
                    let tok5: c_int;
                    let mut aux5: TokenAuxData = zeroed(); /* uninitialized in the C */

                    tok5 = internal_yylex(&raw mut aux5, yyscanner);
                    if tok5 == yytokentype::IDENT as c_int {
                        if plpgsql_parse_tripword(
                            *union_member(&raw mut aux1.lval.str_),
                            *union_member(&raw mut aux3.lval.str_),
                            *union_member(&raw mut aux5.lval.str_),
                            union_member(&raw mut aux1.lval.wdatum),
                            union_member(&raw mut aux1.lval.cword),
                        ) {
                            tok1 = yytokentype::T_DATUM as c_int;
                        } else {
                            tok1 = yytokentype::T_CWORD as c_int;
                        }
                        /* Adjust token length to include A.B.C */
                        aux1.leng = aux5.lloc.wrapping_sub(aux1.lloc).wrapping_add(aux5.leng);
                    } else {
                        /* not A.B.C, so just process A.B */
                        push_back_token(tok5, &raw mut aux5, yyscanner);
                        push_back_token(tok4, &raw mut aux4, yyscanner);
                        if plpgsql_parse_dblword(
                            *union_member(&raw mut aux1.lval.str_),
                            *union_member(&raw mut aux3.lval.str_),
                            union_member(&raw mut aux1.lval.wdatum),
                            union_member(&raw mut aux1.lval.cword),
                        ) {
                            tok1 = yytokentype::T_DATUM as c_int;
                        } else {
                            tok1 = yytokentype::T_CWORD as c_int;
                        }
                        /* Adjust token length to include A.B */
                        aux1.leng = aux3.lloc.wrapping_sub(aux1.lloc).wrapping_add(aux3.leng);
                    }
                } else {
                    /* not A.B.C, so just process A.B */
                    push_back_token(tok4, &raw mut aux4, yyscanner);
                    if plpgsql_parse_dblword(
                        *union_member(&raw mut aux1.lval.str_),
                        *union_member(&raw mut aux3.lval.str_),
                        union_member(&raw mut aux1.lval.wdatum),
                        union_member(&raw mut aux1.lval.cword),
                    ) {
                        tok1 = yytokentype::T_DATUM as c_int;
                    } else {
                        tok1 = yytokentype::T_CWORD as c_int;
                    }
                    /* Adjust token length to include A.B */
                    aux1.leng = aux3.lloc.wrapping_sub(aux1.lloc).wrapping_add(aux3.leng);
                }
            } else {
                /* not A.B, so just process A */
                push_back_token(tok3, &raw mut aux3, yyscanner);
                push_back_token(tok2, &raw mut aux2, yyscanner);
                if plpgsql_parse_word(
                    *union_member(&raw mut aux1.lval.str_),
                    (*yyextra(yyscanner))
                        .core_yy_extra
                        .scanbuf
                        .offset(aux1.lloc as isize),
                    true,
                    union_member(&raw mut aux1.lval.wdatum),
                    union_member(&raw mut aux1.lval.word),
                ) {
                    tok1 = yytokentype::T_DATUM as c_int;
                } else if !(*union_member(&raw mut aux1.lval.word)).quoted && {
                    kwnum = ScanKeywordLookup(
                        (*union_member(&raw mut aux1.lval.word)).ident,
                        &raw const UnreservedPLKeywords.0,
                    );
                    kwnum >= 0
                } {
                    *union_member(&raw mut aux1.lval.keyword) =
                        GetScanKeyword(kwnum, &raw const UnreservedPLKeywords.0);
                    tok1 = UnreservedPLKeywordTokens[kwnum as usize] as c_int;
                } else {
                    tok1 = yytokentype::T_WORD as c_int;
                }
            }
        } else {
            /* not A.B, so just process A */
            push_back_token(tok2, &raw mut aux2, yyscanner);

            /*
             * See if it matches a variable name, except in the context where
             * we are at start of statement and the next token isn't
             * assignment or '['.  In that case, it couldn't validly be a
             * variable name, and skipping the lookup allows variable names to
             * be used that would conflict with plpgsql or core keywords that
             * introduce statements (e.g., "comment").  Without this special
             * logic, every statement-introducing keyword would effectively be
             * reserved in PL/pgSQL, which would be unpleasant.
             *
             * If it isn't a variable name, try to match against unreserved
             * plpgsql keywords.  If not one of those either, it's T_WORD.
             *
             * Note: we must call plpgsql_parse_word even if we don't want to
             * do variable lookup, because it sets up aux1.lval.word for the
             * non-variable cases.
             */
            if plpgsql_parse_word(
                *union_member(&raw mut aux1.lval.str_),
                (*yyextra(yyscanner))
                    .core_yy_extra
                    .scanbuf
                    .offset(aux1.lloc as isize),
                !AT_STMT_START((*yyextra(yyscanner)).plpgsql_yytoken)
                    || (tok2 == b'=' as c_int
                        || tok2 == yytokentype::COLON_EQUALS as c_int
                        || tok2 == b'[' as c_int),
                union_member(&raw mut aux1.lval.wdatum),
                union_member(&raw mut aux1.lval.word),
            ) {
                tok1 = yytokentype::T_DATUM as c_int;
            } else if !(*union_member(&raw mut aux1.lval.word)).quoted && {
                kwnum = ScanKeywordLookup(
                    (*union_member(&raw mut aux1.lval.word)).ident,
                    &raw const UnreservedPLKeywords.0,
                );
                kwnum >= 0
            } {
                *union_member(&raw mut aux1.lval.keyword) =
                    GetScanKeyword(kwnum, &raw const UnreservedPLKeywords.0);
                tok1 = UnreservedPLKeywordTokens[kwnum as usize] as c_int;
            } else {
                tok1 = yytokentype::T_WORD as c_int;
            }
        }
    } else {
        /*
         * Not a potential plpgsql variable name, just return the data.
         *
         * Note that we also come through here if the grammar pushed back a
         * T_DATUM, T_CWORD, T_WORD, or unreserved-keyword token returned by a
         * previous lookup cycle; thus, pushbacks do not incur extra lookup
         * work, since we'll never do the above code twice for the same token.
         * This property also makes it safe to rely on the old value of
         * plpgsql_yytoken in the is-this-start-of-statement test above.
         */
    }

    *yylvalp = aux1.lval;
    *yyllocp = aux1.lloc;
    (*yyextra(yyscanner)).plpgsql_yyleng = aux1.leng;
    (*yyextra(yyscanner)).plpgsql_yytoken = tok1;
    return tok1;
}

/*
 * Return the length of the token last returned by plpgsql_yylex().
 *
 * In the case of compound tokens, the length includes all the parts.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_token_length(yyscanner: yyscan_t) -> c_int {
    return (*yyextra(yyscanner)).plpgsql_yyleng;
}

/*
 * Internal yylex function.  This wraps the core lexer and adds one feature:
 * a token pushback stack.  We also make a couple of trivial single-token
 * translations from what the core lexer does to what we want, in particular
 * interfacing from the core_YYSTYPE to YYSTYPE union.
 */
unsafe fn internal_yylex(auxdata: *mut TokenAuxData, yyscanner: yyscan_t) -> c_int {
    let mut token: c_int;
    let yytext: *const c_char;

    if (*yyextra(yyscanner)).num_pushbacks > 0 {
        (*yyextra(yyscanner)).num_pushbacks -= 1;
        /* num_pushbacks is in 0..MAX_PUSHBACKS (push_back_token checks) */
        token = (*yyextra(yyscanner)).pushback_token[(*yyextra(yyscanner)).num_pushbacks as usize];
        *auxdata =
            (*yyextra(yyscanner)).pushback_auxdata[(*yyextra(yyscanner)).num_pushbacks as usize];
    } else {
        token = core_yylex(
            union_member(&raw mut (*auxdata).lval.core_yystype),
            &raw mut (*auxdata).lloc,
            yyscanner,
        );

        /* remember the length of yytext before it gets changed */
        yytext = (*yyextra(yyscanner))
            .core_yy_extra
            .scanbuf
            .offset((*auxdata).lloc as isize);
        (*auxdata).leng = libc::strlen(yytext) as c_int;

        /* Check for << >> and #, which the core considers operators */
        if token == yytokentype::Op as c_int {
            if libc::strcmp(*union_member(&raw mut (*auxdata).lval.str_), c"<<".as_ptr()) == 0 {
                token = yytokentype::LESS_LESS as c_int;
            } else if libc::strcmp(*union_member(&raw mut (*auxdata).lval.str_), c">>".as_ptr())
                == 0
            {
                token = yytokentype::GREATER_GREATER as c_int;
            } else if libc::strcmp(*union_member(&raw mut (*auxdata).lval.str_), c"#".as_ptr()) == 0
            {
                token = b'#' as c_int;
            }
        }
        /* The core returns PARAM as ival, but we treat it like IDENT */
        else if token == yytokentype::PARAM as c_int {
            *union_member(&raw mut (*auxdata).lval.str_) = pstrdup(yytext);
        }
    }

    return token;
}

/*
 * Push back a token to be re-read by next internal_yylex() call.
 */
unsafe fn push_back_token(token: c_int, auxdata: *mut TokenAuxData, yyscanner: yyscan_t) {
    pg_func!(push_back_token);

    if (*yyextra(yyscanner)).num_pushbacks >= MAX_PUSHBACKS {
        elog!(ERROR, "too many tokens pushed back");
    }
    (*yyextra(yyscanner)).pushback_token[(*yyextra(yyscanner)).num_pushbacks as usize] = token;
    (*yyextra(yyscanner)).pushback_auxdata[(*yyextra(yyscanner)).num_pushbacks as usize] = *auxdata;
    (*yyextra(yyscanner)).num_pushbacks += 1;
}

/*
 * Push back a single token to be re-read by next plpgsql_yylex() call.
 *
 * NOTE: this does not cause yylval or yylloc to "back up".  Also, it
 * is not a good idea to push back a token code other than what you read.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_push_back_token(
    token: c_int,
    yylvalp: *mut YYSTYPE,
    yyllocp: *mut c_int,
    yyscanner: yyscan_t,
) {
    let mut auxdata: TokenAuxData = zeroed(); /* uninitialized in the C */

    auxdata.lval = *yylvalp;
    auxdata.lloc = *yyllocp;
    auxdata.leng = (*yyextra(yyscanner)).plpgsql_yyleng;
    push_back_token(token, &raw mut auxdata, yyscanner);
}

/*
 * Tell whether a token is an unreserved keyword.
 *
 * (If it is, its lowercased form was returned as the token value, so we
 * do not need to offer that data here.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_token_is_unreserved_keyword(token: c_int) -> bool {
    let mut i: c_int;

    /* for (i = 0; i < lengthof(UnreservedPLKeywordTokens); i++) */
    i = 0;
    while (i as usize) < UnreservedPLKeywordTokens.len() {
        if UnreservedPLKeywordTokens[i as usize] as c_int == token {
            return true;
        }
        i += 1;
    }
    return false;
}

/*
 * Append the function text starting at startlocation and extending to
 * (not including) endlocation onto the existing contents of "buf".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_append_source_text(
    buf: StringInfo,
    startlocation: c_int,
    endlocation: c_int,
    yyscanner: yyscan_t,
) {
    Assert!(startlocation <= endlocation);
    appendBinaryStringInfo(
        buf,
        (*yyextra(yyscanner))
            .scanorig
            .offset(startlocation as isize)
            .cast::<c_void>(),
        endlocation.wrapping_sub(startlocation),
    );
}

/*
 * Peek one token ahead in the input stream.  Only the token code is
 * made available, not any of the auxiliary info such as location.
 *
 * NB: no variable or unreserved keyword lookup is performed here, they will
 * be returned as IDENT. Reserved keywords are resolved as usual.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_peek(yyscanner: yyscan_t) -> c_int {
    let tok1: c_int;
    let mut aux1: TokenAuxData = zeroed(); /* uninitialized in the C */

    tok1 = internal_yylex(&raw mut aux1, yyscanner);
    push_back_token(tok1, &raw mut aux1, yyscanner);
    return tok1;
}

/*
 * Peek two tokens ahead in the input stream. The first token and its
 * location in the query are returned in *tok1_p and *tok1_loc, second token
 * and its location in *tok2_p and *tok2_loc.
 *
 * NB: no variable or unreserved keyword lookup is performed here, they will
 * be returned as IDENT. Reserved keywords are resolved as usual.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_peek2(
    tok1_p: *mut c_int,
    tok2_p: *mut c_int,
    tok1_loc: *mut c_int,
    tok2_loc: *mut c_int,
    yyscanner: yyscan_t,
) {
    let tok1: c_int;
    let tok2: c_int;
    let mut aux1: TokenAuxData = zeroed(); /* uninitialized in the C */
    let mut aux2: TokenAuxData = zeroed(); /* uninitialized in the C */

    tok1 = internal_yylex(&raw mut aux1, yyscanner);
    tok2 = internal_yylex(&raw mut aux2, yyscanner);

    *tok1_p = tok1;
    if !tok1_loc.is_null() {
        *tok1_loc = aux1.lloc;
    }
    *tok2_p = tok2;
    if !tok2_loc.is_null() {
        *tok2_loc = aux2.lloc;
    }

    push_back_token(tok2, &raw mut aux2, yyscanner);
    push_back_token(tok1, &raw mut aux1, yyscanner);
}

/*
 * plpgsql_scanner_errposition
 *		Report an error cursor position, if possible.
 *
 * This is expected to be used within an ereport() call.  The return value
 * is a dummy (always 0, in fact).
 *
 * Note that this can only be used for messages emitted during initial
 * parsing of a plpgsql function, since it requires the scanorig string
 * to still be available.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_scanner_errposition(
    location: c_int,
    yyscanner: yyscan_t,
) -> c_int {
    let pos: c_int;

    if location < 0 || (*yyextra(yyscanner)).scanorig.is_null() {
        return 0; /* no-op if location is unknown */
    }

    /* Convert byte offset to character number */
    pos = pg_mbstrlen_with_len((*yyextra(yyscanner)).scanorig, location).wrapping_add(1);
    /* And pass it to the ereport mechanism */
    let _ = internalerrposition(pos);
    /* Also pass the function body string */
    return internalerrquery((*yyextra(yyscanner)).scanorig);
}

/*
 * plpgsql_yyerror
 *		Report a lexer or grammar error.
 *
 * The message's cursor position refers to the current token (the one
 * last returned by plpgsql_yylex()).
 * This is OK for syntax error messages from the Bison parser, because Bison
 * parsers report error as soon as the first unparsable token is reached.
 * Beware of using yyerror for other purposes, as the cursor position might
 * be misleading!
 *
 * (The second argument is enforced by Bison to match the second argument of
 * yyparse(), but it is not used here.)
 *
 * pg_noreturn in plpgsql.h; its binding returns (), as for every pg_noreturn
 * function (port/RULES.md, section 7), and both branches end in ERROR.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_yyerror(
    yyllocp: *mut c_int,
    plpgsql_parse_result_p: *mut *mut PLpgSQL_stmt_block,
    yyscanner: yyscan_t,
    message: *const c_char,
) {
    pg_func!(plpgsql_yyerror);
    let _ = plpgsql_parse_result_p;
    let yytext: *mut c_char = (*yyextra(yyscanner))
        .core_yy_extra
        .scanbuf
        .offset(*yyllocp as isize);

    if *yytext == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            /* translator: %s is typically the translation of "syntax error" */
            errmsg!(
                "%s at end of input",
                /* _(message) */
                dgettext(TEXTDOMAIN.as_ptr(), message)
            ),
            plpgsql_scanner_errposition(*yyllocp, yyscanner)
        );
    } else {
        /*
         * If we have done any lookahead then flex will have restored the
         * character after the end-of-token.  Zap it again so that we report
         * only the single token here.  This modifies scanbuf but we no longer
         * care about that.
         */
        *yytext.offset((*yyextra(yyscanner)).plpgsql_yyleng as isize) = 0;

        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            /* translator: first %s is typically the translation of "syntax error" */
            errmsg!(
                "%s at or near \"%s\"",
                /* _(message) */
                dgettext(TEXTDOMAIN.as_ptr(), message),
                yytext
            ),
            plpgsql_scanner_errposition(*yyllocp, yyscanner)
        );
    }
}

/*
 * Given a location (a byte offset in the function source text),
 * return a line number.
 *
 * We expect that this is typically called for a sequence of increasing
 * location values, so optimize accordingly by tracking the endpoints
 * of the "current" line.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_location_to_lineno(location: c_int, yyscanner: yyscan_t) -> c_int {
    let loc: *const c_char;

    if location < 0 || (*yyextra(yyscanner)).scanorig.is_null() {
        return 0; /* garbage in, garbage out */
    }
    loc = (*yyextra(yyscanner)).scanorig.offset(location as isize);

    /* be correct, but not fast, if input location goes backwards */
    if loc < (*yyextra(yyscanner)).cur_line_start {
        location_lineno_init(yyscanner);
    }

    while !(*yyextra(yyscanner)).cur_line_end.is_null() && loc > (*yyextra(yyscanner)).cur_line_end
    {
        (*yyextra(yyscanner)).cur_line_start = (*yyextra(yyscanner)).cur_line_end.add(1);
        (*yyextra(yyscanner)).cur_line_num = (*yyextra(yyscanner)).cur_line_num.wrapping_add(1);
        (*yyextra(yyscanner)).cur_line_end =
            libc::strchr((*yyextra(yyscanner)).cur_line_start, b'\n' as c_int);
    }

    return (*yyextra(yyscanner)).cur_line_num;
}

/* initialize or reset the state for plpgsql_location_to_lineno */
unsafe fn location_lineno_init(yyscanner: yyscan_t) {
    (*yyextra(yyscanner)).cur_line_start = (*yyextra(yyscanner)).scanorig;
    (*yyextra(yyscanner)).cur_line_num = 1;

    (*yyextra(yyscanner)).cur_line_end =
        libc::strchr((*yyextra(yyscanner)).cur_line_start, b'\n' as c_int);
}

/* return the most recently computed lineno */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_latest_lineno(yyscanner: yyscan_t) -> c_int {
    return (*yyextra(yyscanner)).cur_line_num;
}

/*
 * Called before any actual parsing is done
 *
 * Note: the passed "str" must remain valid until plpgsql_scanner_finish().
 * Although it is not fed directly to flex, we need the original string
 * to cite in error messages.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_scanner_init(str: *const c_char) -> yyscan_t {
    let yyscanner: yyscan_t;
    let yyext: *mut plpgsql_yy_extra_type = palloc0_object::<plpgsql_yy_extra_type>();

    /* Start up the core scanner */
    yyscanner = scanner_init(
        str,
        yyext as *mut core_yy_extra_type,
        &raw const ReservedPLKeywords.0,
        ReservedPLKeywordTokens.as_ptr(),
    );

    /*
     * scanorig points to the original string, which unlike the scanner's
     * scanbuf won't be modified on-the-fly by flex.  Notice that although
     * yytext points into scanbuf, we rely on being able to apply locations
     * (offsets from string start) to scanorig as well.
     */
    (*yyext).scanorig = str;

    /* Other setup */
    plpgsql_IdentifierLookup = IDENTIFIER_LOOKUP_NORMAL;
    (*yyext).plpgsql_yytoken = 0;

    (*yyext).num_pushbacks = 0;

    location_lineno_init(yyscanner);

    return yyscanner;
}

/*
 * Called after parsing is done to clean up after plpgsql_scanner_init()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_scanner_finish(yyscanner: yyscan_t) {
    /* release storage */
    scanner_finish(yyscanner);
}

/*
 * The variable's type against plpgsql.h's declaration, and the layouts of
 * the structs defined above against the C compiler's (sizeof and offsetof
 * printed by a C program compiled against 19.0's headers and pl_gram.h, on
 * arm64 macOS; the same on every LP64 target, which is what the port
 * supports).
 */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut IdentifierLookup; 2] = [
            &raw mut crate::plpgsql::plpgsql_IdentifierLookup,
            &raw mut plpgsql_IdentifierLookup,
        ];
    }
};
const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(size_of::<TokenAuxData>() == 40);
    assert!(offset_of!(TokenAuxData, lval) == 0);
    assert!(offset_of!(TokenAuxData, lloc) == 32);
    assert!(offset_of!(TokenAuxData, leng) == 36);
    assert!(size_of::<plpgsql_yy_extra_type>() == 312);
    assert!(offset_of!(plpgsql_yy_extra_type, core_yy_extra) == 0);
    assert!(offset_of!(plpgsql_yy_extra_type, scanorig) == 88);
    assert!(offset_of!(plpgsql_yy_extra_type, plpgsql_yyleng) == 96);
    assert!(offset_of!(plpgsql_yy_extra_type, plpgsql_yytoken) == 100);
    assert!(offset_of!(plpgsql_yy_extra_type, num_pushbacks) == 104);
    assert!(offset_of!(plpgsql_yy_extra_type, pushback_token) == 108);
    assert!(offset_of!(plpgsql_yy_extra_type, pushback_auxdata) == 128);
    assert!(offset_of!(plpgsql_yy_extra_type, cur_line_start) == 288);
    assert!(offset_of!(plpgsql_yy_extra_type, cur_line_end) == 296);
    assert!(offset_of!(plpgsql_yy_extra_type, cur_line_num) == 304);
    assert!(size_of::<yyguts_t>() == 8);
};
