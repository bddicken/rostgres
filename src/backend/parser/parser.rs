/*-------------------------------------------------------------------------
 *
 * parser.rs
 *		Main entry point/driver for PostgreSQL grammar
 *
 * Note that the grammar is not allowed to perform any table access
 * (since we need to be able to do basic parsing even while inside an
 * aborted transaction).  Therefore, the data structures returned by
 * the grammar are "raw" parsetrees that still need to be analyzed by
 * analyze.c and related files.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/parser/parser.rs
 *
 * Ported from parser.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_uint, c_void};
use core::mem::MaybeUninit;
use core::ptr::null_mut;

use pg_sys::gramparse::YYSTYPE;
use pg_sys::libc::{isxdigit, strlen};
use pg_sys::*;

pg_check_decl!(raw_parser(_, _));
pg_check_decl!(base_yylex(_, _, _));

/*
 * The grammar's token codes, from gram.h (pg_sys::yytokentype, which bindgen
 * makes of bison's enum yytokentype), as int, the type the C compares them
 * in.  Named as in the C, so that they can be case labels.
 */
const IDENT: c_int = yytokentype::IDENT as c_int;
const UIDENT: c_int = yytokentype::UIDENT as c_int;
const SCONST: c_int = yytokentype::SCONST as c_int;
const USCONST: c_int = yytokentype::USCONST as c_int;
const BETWEEN: c_int = yytokentype::BETWEEN as c_int;
const FIRST_P: c_int = yytokentype::FIRST_P as c_int;
const FORMAT: c_int = yytokentype::FORMAT as c_int;
const ILIKE: c_int = yytokentype::ILIKE as c_int;
const IN_P: c_int = yytokentype::IN_P as c_int;
const JSON: c_int = yytokentype::JSON as c_int;
const LAST_P: c_int = yytokentype::LAST_P as c_int;
const LIKE: c_int = yytokentype::LIKE as c_int;
const NOT: c_int = yytokentype::NOT as c_int;
const NULLS_P: c_int = yytokentype::NULLS_P as c_int;
const ORDINALITY: c_int = yytokentype::ORDINALITY as c_int;
const SIMILAR: c_int = yytokentype::SIMILAR as c_int;
const TIME: c_int = yytokentype::TIME as c_int;
const UESCAPE: c_int = yytokentype::UESCAPE as c_int;
const WITH: c_int = yytokentype::WITH as c_int;
const WITHOUT: c_int = yytokentype::WITHOUT as c_int;
const FORMAT_LA: c_int = yytokentype::FORMAT_LA as c_int;
const NOT_LA: c_int = yytokentype::NOT_LA as c_int;
const NULLS_LA: c_int = yytokentype::NULLS_LA as c_int;
const WITH_LA: c_int = yytokentype::WITH_LA as c_int;
const WITHOUT_LA: c_int = yytokentype::WITHOUT_LA as c_int;
const MODE_TYPE_NAME: c_int = yytokentype::MODE_TYPE_NAME as c_int;
const MODE_PLPGSQL_EXPR: c_int = yytokentype::MODE_PLPGSQL_EXPR as c_int;
const MODE_PLPGSQL_ASSIGN1: c_int = yytokentype::MODE_PLPGSQL_ASSIGN1 as c_int;
const MODE_PLPGSQL_ASSIGN2: c_int = yytokentype::MODE_PLPGSQL_ASSIGN2 as c_int;
const MODE_PLPGSQL_ASSIGN3: c_int = yytokentype::MODE_PLPGSQL_ASSIGN3 as c_int;

/*
 * &(lvalp->core_yystype).  The member is the first of the union YYSTYPE,
 * which bindgen gives as a zero-sized field at offset 0; the address of the
 * union is the member's.
 */
#[inline(always)]
unsafe fn core_yystype_of(lvalp: *mut YYSTYPE) -> *mut core_YYSTYPE {
    (&raw mut (*lvalp).core_yystype).cast::<core_YYSTYPE>()
}

/* (the C's prototypes of the static functions: not needed in Rust) */

/*
 * raw_parser
 *		Given a query in string form, do lexical and grammatical analysis.
 *
 * Returns a list of raw (un-analyzed) parse trees.  The contents of the
 * list have the form required by the specified RawParseMode.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn raw_parser(str: *const c_char, mode: RawParseMode) -> *mut List {
    let yyscanner: core_yyscan_t;
    /* uninitialized in the C */
    let mut yyextra: base_yy_extra_type = core::mem::zeroed();
    let yyresult: c_int;

    /* initialize the flex scanner */
    yyscanner = scanner_init(
        str,
        &raw mut yyextra.core_yy_extra,
        &raw const ScanKeywords,
        (&raw const ScanKeywordTokens).cast::<uint16>(),
    );

    /* base_yylex() only needs us to initialize the lookahead token, if any */
    if mode == RAW_PARSE_DEFAULT {
        yyextra.have_lookahead = false;
    } else {
        /* this array is indexed by RawParseMode enum */
        static mode_token: [c_int; RAW_PARSE_PLPGSQL_ASSIGN3 as usize + 1] = {
            let mut a: [c_int; RAW_PARSE_PLPGSQL_ASSIGN3 as usize + 1] =
                [0; RAW_PARSE_PLPGSQL_ASSIGN3 as usize + 1];
            a[RAW_PARSE_DEFAULT as usize] = 0;
            a[RAW_PARSE_TYPE_NAME as usize] = MODE_TYPE_NAME;
            a[RAW_PARSE_PLPGSQL_EXPR as usize] = MODE_PLPGSQL_EXPR;
            a[RAW_PARSE_PLPGSQL_ASSIGN1 as usize] = MODE_PLPGSQL_ASSIGN1;
            a[RAW_PARSE_PLPGSQL_ASSIGN2 as usize] = MODE_PLPGSQL_ASSIGN2;
            a[RAW_PARSE_PLPGSQL_ASSIGN3 as usize] = MODE_PLPGSQL_ASSIGN3;
            a
        };

        yyextra.have_lookahead = true;
        yyextra.lookahead_token = *mode_token.as_ptr().add(mode as usize);
        yyextra.lookahead_yylloc = 0;
        yyextra.lookahead_end = null_mut();
    }

    /* initialize the bison parser */
    parser_init(&raw mut yyextra);

    /* Parse! */
    yyresult = base_yyparse(yyscanner);

    /* Clean up (release memory) */
    scanner_finish(yyscanner);

    if yyresult != 0 {
        /* error */
        return null_mut();
    }

    yyextra.parsetree
}

/*
 * Intermediate filter between parser and core lexer (core_yylex in scan.l).
 *
 * This filter is needed because in some cases the standard SQL grammar
 * requires more than one token lookahead.  We reduce these cases to one-token
 * lookahead by replacing tokens here, in order to keep the grammar LALR(1).
 *
 * Using a filter is simpler than trying to recognize multiword tokens
 * directly in scan.l, because we'd have to allow for comments between the
 * words.  Furthermore it's not clear how to do that without re-introducing
 * scanner backtrack, which would cost more performance than this filter
 * layer does.
 *
 * We also use this filter to convert UIDENT and USCONST sequences into
 * plain IDENT and SCONST tokens.  While that could be handled by additional
 * productions in the main grammar, it's more efficient to do it like this.
 *
 * The filter also provides a convenient place to translate between
 * the core_YYSTYPE and YYSTYPE representations (which are really the
 * same thing anyway, but notationally they're different).
 */
/* the C's one-case switch statements are kept, with their case labels */
#[allow(clippy::single_match)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn base_yylex(
    lvalp: *mut YYSTYPE,
    llocp: *mut c_int, /* YYLTYPE */
    yyscanner: core_yyscan_t,
) -> c_int {
    let yyextra: *mut base_yy_extra_type = pg_yyget_extra(yyscanner);
    let mut cur_token: c_int;
    let mut next_token: c_int;
    let cur_token_length: c_int;
    let mut cur_yylloc: c_int; /* YYLTYPE */

    /* Get next token --- we might already have it */
    if (*yyextra).have_lookahead {
        cur_token = (*yyextra).lookahead_token;
        *core_yystype_of(lvalp) = (*yyextra).lookahead_yylval;
        *llocp = (*yyextra).lookahead_yylloc;
        if !(*yyextra).lookahead_end.is_null() {
            *(*yyextra).lookahead_end = (*yyextra).lookahead_hold_char;
        }
        (*yyextra).have_lookahead = false;
    } else {
        cur_token = core_yylex(core_yystype_of(lvalp), llocp, yyscanner);
    }

    /*
     * If this token isn't one that requires lookahead, just return it.  If it
     * does, determine the token length.  (We could get that via strlen(), but
     * since we have such a small set of possibilities, hardwiring seems
     * feasible and more efficient --- at least for the fixed-length cases.)
     */
    match cur_token {
        FORMAT => {
            cur_token_length = 6;
        }
        NOT => {
            cur_token_length = 3;
        }
        NULLS_P => {
            cur_token_length = 5;
        }
        WITH => {
            cur_token_length = 4;
        }
        UIDENT | USCONST => {
            cur_token_length =
                strlen((*yyextra).core_yy_extra.scanbuf.offset(*llocp as isize)) as c_int;
        }
        WITHOUT => {
            cur_token_length = 7;
        }
        _ => {
            return cur_token;
        }
    }

    /*
     * Identify end+1 of current token.  core_yylex() has temporarily stored a
     * '\0' here, and will undo that when we call it again.  We need to redo
     * it to fully revert the lookahead call for error reporting purposes.
     */
    (*yyextra).lookahead_end = (*yyextra)
        .core_yy_extra
        .scanbuf
        .offset(*llocp as isize)
        .offset(cur_token_length as isize);
    Assert!(*(*yyextra).lookahead_end == b'\0' as c_char);

    /*
     * Save and restore *llocp around the call.  It might look like we could
     * avoid this by just passing &lookahead_yylloc to core_yylex(), but that
     * does not work because flex actually holds onto the last-passed pointer
     * internally, and will use that for error reporting.  We need any error
     * reports to point to the current token, not the next one.
     */
    cur_yylloc = *llocp;

    /* Get next token, saving outputs into lookahead variables */
    next_token = core_yylex(&raw mut (*yyextra).lookahead_yylval, llocp, yyscanner);
    (*yyextra).lookahead_token = next_token;
    (*yyextra).lookahead_yylloc = *llocp;

    *llocp = cur_yylloc;

    /* Now revert the un-truncation of the current token */
    (*yyextra).lookahead_hold_char = *(*yyextra).lookahead_end;
    *(*yyextra).lookahead_end = b'\0' as c_char;

    (*yyextra).have_lookahead = true;

    /* Replace cur_token if needed, based on lookahead */
    match cur_token {
        FORMAT => {
            /* Replace FORMAT by FORMAT_LA if it's followed by JSON */
            match next_token {
                JSON => {
                    cur_token = FORMAT_LA;
                }
                _ => {}
            }
        }

        NOT => {
            /* Replace NOT by NOT_LA if it's followed by BETWEEN, IN, etc */
            match next_token {
                BETWEEN | IN_P | LIKE | ILIKE | SIMILAR => {
                    cur_token = NOT_LA;
                }
                _ => {}
            }
        }

        NULLS_P => {
            /* Replace NULLS_P by NULLS_LA if it's followed by FIRST or LAST */
            match next_token {
                FIRST_P | LAST_P => {
                    cur_token = NULLS_LA;
                }
                _ => {}
            }
        }

        WITH => {
            /* Replace WITH by WITH_LA if it's followed by TIME or ORDINALITY */
            match next_token {
                TIME | ORDINALITY => {
                    cur_token = WITH_LA;
                }
                _ => {}
            }
        }

        WITHOUT => {
            /* Replace WITHOUT by WITHOUT_LA if it's followed by TIME */
            match next_token {
                TIME => {
                    cur_token = WITHOUT_LA;
                }
                _ => {}
            }
        }

        UIDENT | USCONST => {
            /* Look ahead for UESCAPE */
            if next_token == UESCAPE {
                /* Yup, so get third token, which had better be SCONST */
                let escstr: *const c_char;

                /* Again save and restore *llocp */
                cur_yylloc = *llocp;

                /* Un-truncate current token so errors point to third token */
                *(*yyextra).lookahead_end = (*yyextra).lookahead_hold_char;

                /* Get third token */
                next_token = core_yylex(&raw mut (*yyextra).lookahead_yylval, llocp, yyscanner);

                /* If we throw error here, it will point to third token */
                if next_token != SCONST {
                    scanner_yyerror(
                        c"UESCAPE must be followed by a simple string literal".as_ptr(),
                        yyscanner,
                    );
                }

                escstr = (*yyextra).lookahead_yylval.str_;
                if strlen(escstr) != 1 || !check_uescapechar(*escstr.offset(0) as c_uchar) {
                    scanner_yyerror(c"invalid Unicode escape character".as_ptr(), yyscanner);
                }

                /* Now restore *llocp; errors will point to first token */
                *llocp = cur_yylloc;

                /* Apply Unicode conversion */
                (*core_yystype_of(lvalp)).str_ = str_udeescape(
                    (*core_yystype_of(lvalp)).str_,
                    *escstr.offset(0),
                    *llocp,
                    yyscanner,
                );

                /*
                 * We don't need to revert the un-truncation of UESCAPE.  What
                 * we do want to do is clear have_lookahead, thereby consuming
                 * all three tokens.
                 */
                (*yyextra).have_lookahead = false;
            } else {
                /* No UESCAPE, so convert using default escape character */
                (*core_yystype_of(lvalp)).str_ = str_udeescape(
                    (*core_yystype_of(lvalp)).str_,
                    b'\\' as c_char,
                    *llocp,
                    yyscanner,
                );
            }

            if cur_token == UIDENT {
                /* It's an identifier, so truncate as appropriate */
                truncate_identifier(
                    (*core_yystype_of(lvalp)).str_,
                    strlen((*core_yystype_of(lvalp)).str_) as c_int,
                    true,
                );
                cur_token = IDENT;
            } else if cur_token == USCONST {
                cur_token = SCONST;
            }
        }

        _ => {}
    }

    cur_token
}

/* convert hex digit (caller should have verified that) to value */
unsafe fn hexval(c: c_uchar) -> c_uint {
    pg_func!(hexval);
    if c >= b'0' && c <= b'9' {
        return (c as c_int - b'0' as c_int) as c_uint;
    }
    if c >= b'a' && c <= b'f' {
        return (c as c_int - b'a' as c_int + 0xA) as c_uint;
    }
    if c >= b'A' && c <= b'F' {
        return (c as c_int - b'A' as c_int + 0xA) as c_uint;
    }
    elog!(ERROR, "invalid hexadecimal digit");
    /* return 0;  not reached */
}

/* is Unicode code point acceptable? */
unsafe fn check_unicode_value(c: char32_t) {
    pg_func!(check_unicode_value);
    if !is_valid_unicode_codepoint(c) {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("invalid Unicode escape value")
        );
    }
}

/* is 'escape' acceptable as Unicode escape character (UESCAPE syntax) ? */
#[allow(clippy::needless_bool)] /* the C's if/else, as written */
unsafe fn check_uescapechar(escape: c_uchar) -> bool {
    if isxdigit(escape as c_int) != 0
        || escape == b'+'
        || escape == b'\''
        || escape == b'"'
        || scanner_isspace(escape as c_char)
    {
        false
    } else {
        true
    }
}

/*
 * Process Unicode escapes in "str", producing a palloc'd plain string
 *
 * escape: the escape character to use
 * position: start position of U&'' or U&"" string token
 * yyscanner: context information needed for error reports
 */
unsafe fn str_udeescape(
    str: *const c_char,
    escape: c_char,
    position: c_int,
    yyscanner: core_yyscan_t,
) -> *mut c_char {
    pg_func!(str_udeescape);
    let mut in_: *const c_char;
    let mut new: *mut c_char;
    let mut out: *mut c_char;
    let mut new_len: usize;
    let mut pair_first: char16_t = 0;
    let mut scbstate = MaybeUninit::<ScannerCallbackState>::uninit();

    /*
     * Guesstimate that result will be no longer than input, but allow enough
     * padding for Unicode conversion.
     */
    new_len = strlen(str) + MAX_UNICODE_EQUIVALENT_STRING as usize + 1;
    new = palloc(new_len) as *mut c_char;

    in_ = str;
    out = new;

    /* the C's "goto invalid_pair" jumps to the end of this block */
    'invalid_pair: {
        while *in_ != 0 {
            /* Enlarge string if needed */
            let out_dist: usize = out.offset_from(new) as usize;

            if out_dist > new_len - (MAX_UNICODE_EQUIVALENT_STRING as usize + 1) {
                new_len *= 2;
                new = repalloc(new as *mut c_void, new_len) as *mut c_char;
                out = new.add(out_dist);
            }

            if *in_.offset(0) == escape {
                /*
                 * Any errors reported while processing this escape sequence will
                 * have an error cursor pointing at the escape.
                 */
                setup_scanner_errposition_callback(
                    scbstate.as_mut_ptr(),
                    yyscanner,
                    (in_.offset_from(str) + position as isize + 3) as c_int,
                ); /* 3 for U&" */
                if *in_.offset(1) == escape {
                    if pair_first != 0 {
                        break 'invalid_pair;
                    }
                    *out = escape;
                    out = out.add(1);
                    in_ = in_.add(2);
                } else if isxdigit(*in_.offset(1) as c_uchar as c_int) != 0
                    && isxdigit(*in_.offset(2) as c_uchar as c_int) != 0
                    && isxdigit(*in_.offset(3) as c_uchar as c_int) != 0
                    && isxdigit(*in_.offset(4) as c_uchar as c_int) != 0
                {
                    let mut unicode: char32_t;

                    unicode = (hexval(*in_.offset(1) as c_uchar) << 12)
                        + (hexval(*in_.offset(2) as c_uchar) << 8)
                        + (hexval(*in_.offset(3) as c_uchar) << 4)
                        + hexval(*in_.offset(4) as c_uchar);
                    check_unicode_value(unicode);
                    if pair_first != 0 {
                        if is_utf16_surrogate_second(unicode) {
                            unicode = surrogate_pair_to_codepoint(pair_first, unicode as char16_t);
                            pair_first = 0;
                        } else {
                            break 'invalid_pair;
                        }
                    } else if is_utf16_surrogate_second(unicode) {
                        break 'invalid_pair;
                    }

                    if is_utf16_surrogate_first(unicode) {
                        pair_first = unicode as char16_t;
                    } else {
                        pg_unicode_to_server(unicode, out as *mut c_uchar);
                        out = out.add(strlen(out));
                    }
                    in_ = in_.add(5);
                } else if *in_.offset(1) == b'+' as c_char
                    && isxdigit(*in_.offset(2) as c_uchar as c_int) != 0
                    && isxdigit(*in_.offset(3) as c_uchar as c_int) != 0
                    && isxdigit(*in_.offset(4) as c_uchar as c_int) != 0
                    && isxdigit(*in_.offset(5) as c_uchar as c_int) != 0
                    && isxdigit(*in_.offset(6) as c_uchar as c_int) != 0
                    && isxdigit(*in_.offset(7) as c_uchar as c_int) != 0
                {
                    let mut unicode: char32_t;

                    unicode = (hexval(*in_.offset(2) as c_uchar) << 20)
                        + (hexval(*in_.offset(3) as c_uchar) << 16)
                        + (hexval(*in_.offset(4) as c_uchar) << 12)
                        + (hexval(*in_.offset(5) as c_uchar) << 8)
                        + (hexval(*in_.offset(6) as c_uchar) << 4)
                        + hexval(*in_.offset(7) as c_uchar);
                    check_unicode_value(unicode);
                    if pair_first != 0 {
                        if is_utf16_surrogate_second(unicode) {
                            unicode = surrogate_pair_to_codepoint(pair_first, unicode as char16_t);
                            pair_first = 0;
                        } else {
                            break 'invalid_pair;
                        }
                    } else if is_utf16_surrogate_second(unicode) {
                        break 'invalid_pair;
                    }

                    if is_utf16_surrogate_first(unicode) {
                        pair_first = unicode as char16_t;
                    } else {
                        pg_unicode_to_server(unicode, out as *mut c_uchar);
                        out = out.add(strlen(out));
                    }
                    in_ = in_.add(8);
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!("invalid Unicode escape"),
                        errhint!("Unicode escapes must be \\XXXX or \\+XXXXXX.")
                    );
                }

                cancel_scanner_errposition_callback(scbstate.as_mut_ptr());
            } else {
                if pair_first != 0 {
                    break 'invalid_pair;
                }

                *out = *in_;
                out = out.add(1);
                in_ = in_.add(1);
            }
        }

        /* unfinished surrogate pair? */
        if pair_first != 0 {
            break 'invalid_pair;
        }

        *out = b'\0' as c_char;
        return new;
    }

    /*
     * We might get here with the error callback active, or not.  Call
     * scanner_errposition to make sure an error cursor appears; if the
     * callback is active, this is duplicative but harmless.
     */
    /* invalid_pair: */
    ereport!(
        ERROR,
        errcode(ERRCODE_SYNTAX_ERROR),
        errmsg!("invalid Unicode surrogate pair"),
        scanner_errposition(
            (in_.offset_from(str) + position as isize + 3) as c_int, /* 3 for U&" */
            yyscanner
        )
    );
    /* return NULL;  keep compiler quiet */
}
