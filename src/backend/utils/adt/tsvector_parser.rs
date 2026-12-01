/*-------------------------------------------------------------------------
 *
 * tsvector_parser.rs
 *	  Parser for tsvector
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/tsvector_parser.rs
 *
 * Ported from tsvector_parser.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_void};

use pg_sys::libc::{atoi, isdigit, isspace};
use pg_sys::*;

pg_check_decl!(init_tsvector_parser(_, _, _));
pg_check_decl!(reset_tsvector_parser(_, _));
pg_check_decl!(close_tsvector_parser(_));
pg_check_decl!(gettoken_tsvector(_, _, _, _, _, _));

/*
 * Private state of tsvector parser.  Note that tsquery also uses this code to
 * parse its input, hence the boolean flags.  The oprisdelim and is_tsquery
 * flags are both true or both false in current usage, but we keep them
 * separate for clarity.
 *
 * If oprisdelim is set, the following characters are treated as delimiters
 * (in addition to whitespace): ! | & ( )
 *
 * is_tsquery affects *only* the content of error messages.
 *
 * is_web can be true to further modify tsquery parsing.
 *
 * If escontext is an ErrorSaveContext node, then soft errors can be
 * captured there rather than being thrown.
 */
/*
 * tsearch/ts_utils.h declares this struct without defining it, so the
 * bindings carry it as an opaque pg_sys::TSVectorParseStateData, and
 * TSVectorParseState as a pointer to that.  The definition here is a type of
 * its own, which shadows the opaque one in this file, as does the typedef
 * below.  The exported functions take and return pg_sys::TSVectorParseState,
 * as their declarations say, and convert the pointer on the way in or out.
 */
#[repr(C)]
struct TSVectorParseStateData {
    prsbuf: *mut c_char,   /* next input character */
    bufstart: *mut c_char, /* whole string (used only for errors) */
    word: *mut c_char,     /* buffer to hold the current word */
    len: c_int,            /* size in bytes allocated for 'word' */
    eml: c_int,            /* max bytes per character */
    oprisdelim: bool,      /* treat ! | * ( ) as delimiters? */
    is_tsquery: bool,      /* say "tsquery" not "tsvector" in errors? */
    is_web: bool,          /* we're in websearch_to_tsquery() */
    escontext: *mut Node,  /* for soft error reporting */
}

/* typedef struct TSVectorParseStateData *TSVectorParseState; (ts_utils.h) */
type TSVectorParseState = *mut TSVectorParseStateData;

/*
 * Initializes a parser state object for the given input string.
 * A bitmask of flags (see ts_utils.h) and an error context object
 * can be provided as well.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn init_tsvector_parser(
    input: *mut c_char,
    flags: c_int,
    escontext: *mut Node,
) -> pg_sys::TSVectorParseState {
    let state: TSVectorParseState;

    state = palloc_object::<TSVectorParseStateData>();
    (*state).prsbuf = input;
    (*state).bufstart = input;
    (*state).len = 32;
    /* the int len is converted to Size by the call */
    (*state).word = palloc((*state).len as Size) as *mut c_char;
    (*state).eml = pg_database_encoding_max_length();
    (*state).oprisdelim = (flags & P_TSV_OPR_IS_DELIM) != 0;
    (*state).is_tsquery = (flags & P_TSV_IS_TSQUERY) != 0;
    (*state).is_web = (flags & P_TSV_IS_WEB) != 0;
    (*state).escontext = escontext;

    state as pg_sys::TSVectorParseState
}

/*
 * Reinitializes parser to parse 'input', instead of previous input.
 *
 * Note that bufstart (the string reported in errors) is not changed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn reset_tsvector_parser(
    state: pg_sys::TSVectorParseState,
    input: *mut c_char,
) {
    let state: TSVectorParseState = state as TSVectorParseState;

    (*state).prsbuf = input;
}

/*
 * Shuts down a tsvector parser.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn close_tsvector_parser(state: pg_sys::TSVectorParseState) {
    let state: TSVectorParseState = state as TSVectorParseState;

    pfree((*state).word as *mut c_void);
    pfree(state as *mut c_void);
}

/*
 * RESIZEPRSBUF and RETURN_TOKEN, macros in the C that use the locals of
 * gettoken_tsvector, are local macros of that function below.
 */

/* State codes used in gettoken_tsvector */
const WAITWORD: c_int = 1;
const WAITENDWORD: c_int = 2;
const WAITNEXTCHAR: c_int = 3;
const WAITENDCMPLX: c_int = 4;
const WAITPOSINFO: c_int = 5;
const INPOSINFO: c_int = 6;
const WAITPOSDELIM: c_int = 7;
const WAITCHARCMPLX: c_int = 8;

/* #define PRSSYNTAXERROR return prssyntaxerror(state) */
macro_rules! PRSSYNTAXERROR {
    ($state:ident) => {
        return prssyntaxerror($state)
    };
}

unsafe fn prssyntaxerror(state: TSVectorParseState) -> bool {
    pg_func!(prssyntaxerror);
    errsave!(
        (*state).escontext,
        errcode(ERRCODE_SYNTAX_ERROR),
        if (*state).is_tsquery {
            errmsg!("syntax error in tsquery: \"%s\"", (*state).bufstart)
        } else {
            errmsg!("syntax error in tsvector: \"%s\"", (*state).bufstart)
        }
    );
    /* In soft error situation, return false as convenience for caller */
    false
}

/*
 * Get next token from string being parsed. Returns true if successful,
 * false if end of input string is reached or soft error.
 *
 * On success, these output parameters are filled in:
 *
 * *strval		pointer to token
 * *lenval		length of *strval
 * *pos_ptr		pointer to a palloc'd array of positions and weights
 *				associated with the token. If the caller is not interested
 *				in the information, NULL can be supplied. Otherwise
 *				the caller is responsible for pfreeing the array.
 * *poslen		number of elements in *pos_ptr
 * *endptr		scan resumption point
 *
 * Pass NULL for any unwanted output parameters.
 *
 * If state->escontext is an ErrorSaveContext, then caller must check
 * SOFT_ERROR_OCCURRED() to determine whether a "false" result means
 * error or normal end-of-string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gettoken_tsvector(
    state: pg_sys::TSVectorParseState,
    strval: *mut *mut c_char,
    lenval: *mut c_int,
    pos_ptr: *mut *mut WordEntryPos,
    poslen: *mut c_int,
    endptr: *mut *mut c_char,
) -> bool {
    pg_func!(gettoken_tsvector);
    let state: TSVectorParseState = state as TSVectorParseState;
    let mut oldstate: c_int = 0;
    let mut curpos: *mut c_char = (*state).word;
    let mut statecode: c_int = WAITWORD;

    /*
     * pos is for collecting the comma delimited list of positions followed by
     * the actual token.
     */
    let mut pos: *mut WordEntryPos = core::ptr::null_mut();
    let mut npos: c_int = 0; /* elements of pos used */
    let mut posalen: c_int = 0; /* allocated size of pos */

    /* increase the size of 'word' if needed to hold one more character */
    macro_rules! RESIZEPRSBUF {
        () => {{
            /* the ptrdiff_t difference is converted to int */
            let clen: c_int = curpos.offset_from((*state).word) as c_int;
            if clen.wrapping_add((*state).eml) >= (*state).len {
                (*state).len = (*state).len.wrapping_mul(2);
                /* the int len is converted to Size by the call */
                (*state).word =
                    repalloc((*state).word as *mut c_void, (*state).len as Size) as *mut c_char;
                curpos = (*state).word.offset(clen as isize);
            }
        }};
    }

    /* Fills gettoken_tsvector's output parameters, and returns true */
    macro_rules! RETURN_TOKEN {
        () => {{
            if !pos_ptr.is_null() {
                *pos_ptr = pos;
                *poslen = npos;
            } else if !pos.is_null() {
                pfree(pos as *mut c_void);
            }

            if !strval.is_null() {
                *strval = (*state).word;
            }
            if !lenval.is_null() {
                /* the ptrdiff_t difference is converted to int */
                *lenval = curpos.offset_from((*state).word) as c_int;
            }
            if !endptr.is_null() {
                *endptr = (*state).prsbuf;
            }
            return true;
        }};
    }

    loop {
        if statecode == WAITWORD {
            if *(*state).prsbuf == b'\0' as c_char {
                return false;
            } else if !(*state).is_web && t_iseq((*state).prsbuf, b'\'') {
                statecode = WAITENDCMPLX;
            } else if !(*state).is_web && t_iseq((*state).prsbuf, b'\\') {
                statecode = WAITNEXTCHAR;
                oldstate = WAITENDWORD;
            } else if ((*state).oprisdelim && ISOPERATOR((*state).prsbuf))
                || ((*state).is_web && t_iseq((*state).prsbuf, b'"'))
            {
                PRSSYNTAXERROR!(state);
            } else if isspace(*(*state).prsbuf as c_uchar as c_int) == 0 {
                curpos = curpos.offset(ts_copychar_cstr(curpos, (*state).prsbuf) as isize);
                statecode = WAITENDWORD;
            }
        } else if statecode == WAITNEXTCHAR {
            if *(*state).prsbuf == b'\0' as c_char {
                ereturn!(
                    (*state).escontext,
                    false,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("there is no escaped character: \"%s\"", (*state).bufstart)
                );
            } else {
                RESIZEPRSBUF!();
                curpos = curpos.offset(ts_copychar_cstr(curpos, (*state).prsbuf) as isize);
                Assert!(oldstate != 0);
                statecode = oldstate;
            }
        } else if statecode == WAITENDWORD {
            if !(*state).is_web && t_iseq((*state).prsbuf, b'\\') {
                statecode = WAITNEXTCHAR;
                oldstate = WAITENDWORD;
            } else if isspace(*(*state).prsbuf as c_uchar as c_int) != 0
                || *(*state).prsbuf == b'\0' as c_char
                || ((*state).oprisdelim && ISOPERATOR((*state).prsbuf))
                || ((*state).is_web && t_iseq((*state).prsbuf, b'"'))
            {
                RESIZEPRSBUF!();
                if curpos == (*state).word {
                    PRSSYNTAXERROR!(state);
                }
                *curpos = b'\0' as c_char;
                RETURN_TOKEN!();
            } else if t_iseq((*state).prsbuf, b':') {
                if curpos == (*state).word {
                    PRSSYNTAXERROR!(state);
                }
                *curpos = b'\0' as c_char;
                if (*state).oprisdelim {
                    RETURN_TOKEN!();
                } else {
                    statecode = INPOSINFO;
                }
            } else {
                RESIZEPRSBUF!();
                curpos = curpos.offset(ts_copychar_cstr(curpos, (*state).prsbuf) as isize);
            }
        } else if statecode == WAITENDCMPLX {
            if !(*state).is_web && t_iseq((*state).prsbuf, b'\'') {
                statecode = WAITCHARCMPLX;
            } else if !(*state).is_web && t_iseq((*state).prsbuf, b'\\') {
                statecode = WAITNEXTCHAR;
                oldstate = WAITENDCMPLX;
            } else if *(*state).prsbuf == b'\0' as c_char {
                PRSSYNTAXERROR!(state);
            } else {
                RESIZEPRSBUF!();
                curpos = curpos.offset(ts_copychar_cstr(curpos, (*state).prsbuf) as isize);
            }
        } else if statecode == WAITCHARCMPLX {
            if !(*state).is_web && t_iseq((*state).prsbuf, b'\'') {
                RESIZEPRSBUF!();
                curpos = curpos.offset(ts_copychar_cstr(curpos, (*state).prsbuf) as isize);
                statecode = WAITENDCMPLX;
            } else {
                RESIZEPRSBUF!();
                *curpos = b'\0' as c_char;
                if curpos == (*state).word {
                    PRSSYNTAXERROR!(state);
                }
                if (*state).oprisdelim {
                    /* state->prsbuf+=pg_mblen_cstr(state->prsbuf); */
                    RETURN_TOKEN!();
                } else {
                    statecode = WAITPOSINFO;
                }
                continue; /* recheck current character */
            }
        } else if statecode == WAITPOSINFO {
            if t_iseq((*state).prsbuf, b':') {
                statecode = INPOSINFO;
            } else {
                RETURN_TOKEN!();
            }
        } else if statecode == INPOSINFO {
            if isdigit(*(*state).prsbuf as c_uchar as c_int) != 0 {
                if posalen == 0 {
                    posalen = 4;
                    /* the int count is converted to Size by the call */
                    pos = palloc_array::<WordEntryPos>(posalen as Size);
                    npos = 0;
                } else if npos + 1 >= posalen {
                    posalen = posalen.wrapping_mul(2);
                    /* the int count is converted to Size by the call */
                    pos = repalloc_array(pos, posalen as Size);
                }
                npos += 1;
                WEP_SETPOS(
                    pos.offset((npos - 1) as isize),
                    LIMITPOS(atoi((*state).prsbuf)),
                );
                /* we cannot get here in tsquery, so no need for 2 errmsgs */
                if WEP_GETPOS(*pos.offset((npos - 1) as isize)) == 0 {
                    ereturn!(
                        (*state).escontext,
                        false,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!("wrong position info in tsvector: \"%s\"", (*state).bufstart)
                    );
                }
                WEP_SETWEIGHT(pos.offset((npos - 1) as isize), 0);
                statecode = WAITPOSDELIM;
            } else {
                PRSSYNTAXERROR!(state);
            }
        } else if statecode == WAITPOSDELIM {
            if t_iseq((*state).prsbuf, b',') {
                statecode = INPOSINFO;
            } else if t_iseq((*state).prsbuf, b'a')
                || t_iseq((*state).prsbuf, b'A')
                || t_iseq((*state).prsbuf, b'*')
            {
                if WEP_GETWEIGHT(*pos.offset((npos - 1) as isize)) != 0 {
                    PRSSYNTAXERROR!(state);
                }
                WEP_SETWEIGHT(pos.offset((npos - 1) as isize), 3);
            } else if t_iseq((*state).prsbuf, b'b') || t_iseq((*state).prsbuf, b'B') {
                if WEP_GETWEIGHT(*pos.offset((npos - 1) as isize)) != 0 {
                    PRSSYNTAXERROR!(state);
                }
                WEP_SETWEIGHT(pos.offset((npos - 1) as isize), 2);
            } else if t_iseq((*state).prsbuf, b'c') || t_iseq((*state).prsbuf, b'C') {
                if WEP_GETWEIGHT(*pos.offset((npos - 1) as isize)) != 0 {
                    PRSSYNTAXERROR!(state);
                }
                WEP_SETWEIGHT(pos.offset((npos - 1) as isize), 1);
            } else if t_iseq((*state).prsbuf, b'd') || t_iseq((*state).prsbuf, b'D') {
                if WEP_GETWEIGHT(*pos.offset((npos - 1) as isize)) != 0 {
                    PRSSYNTAXERROR!(state);
                }
                WEP_SETWEIGHT(pos.offset((npos - 1) as isize), 0);
            } else if isspace(*(*state).prsbuf as c_uchar as c_int) != 0
                || *(*state).prsbuf == b'\0' as c_char
            {
                RETURN_TOKEN!();
            } else if isdigit(*(*state).prsbuf as c_uchar as c_int) == 0 {
                PRSSYNTAXERROR!(state);
            }
        } else {
            /* internal error */
            elog!(
                ERROR,
                "unrecognized state in gettoken_tsvector: %d",
                statecode
            );
        }

        /* get next char */
        (*state).prsbuf = (*state)
            .prsbuf
            .offset(pg_mblen_cstr((*state).prsbuf) as isize);
    }
}
