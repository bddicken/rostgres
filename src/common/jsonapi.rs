/*-------------------------------------------------------------------------
 *
 * jsonapi.rs
 *		JSON parser and lexer interfaces
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/common/jsonapi.rs
 *
 * Ported from jsonapi.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 * The server's build of the C defines neither FRONTEND nor
 * JSONAPI_USE_PQEXPBUFFER (the latter is libpgcommon_shlib's, for libpq):
 * the macros below are the StringInfo/palloc expansions, and each
 * JSONAPI_USE_PQEXPBUFFER arm, like each FRONTEND arm, is the one line of
 * port/RULES.md section 13.
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_char, c_int, c_uchar, c_uint, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::{memcmp, memcpy, memset, strchr};
use pg_sys::*;

pg_check_decl!(IsValidJsonNumber(_, _));
pg_check_decl!(makeJsonLexContextCstringLen(_, _, _, _, _));
pg_check_decl!(makeJsonLexContextIncremental(_, _, _));
pg_check_decl!(setJsonLexContextOwnsTokens(_, _));
pg_check_decl!(freeJsonLexContext(_));
pg_check_decl!(pg_parse_json(_, _));
pg_check_decl!(json_count_array_elements(_, _));
pg_check_decl!(pg_parse_json_incremental(_, _, _, _, _));
pg_check_decl!(json_lex(_));
pg_check_decl!(json_errdetail(_, _));

/*
 * By default, we will use palloc/pfree along with StringInfo.  In libpq,
 * use malloc and PQExpBuffer, and return JSON_OUT_OF_MEMORY on out-of-memory.
 */
// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

/* #define STRDUP(s) pstrdup(s) */
#[inline(always)]
unsafe fn STRDUP(s: *const c_char) -> *mut c_char {
    pstrdup(s)
}

/* #define ALLOC(size) palloc(size) */
#[inline(always)]
unsafe fn ALLOC(size: Size) -> *mut c_void {
    palloc(size)
}

/* #define ALLOC0(size) palloc0(size) */
#[inline(always)]
unsafe fn ALLOC0(size: Size) -> *mut c_void {
    palloc0(size)
}

/* #define REALLOC repalloc */
#[inline(always)]
unsafe fn REALLOC(pointer: *mut c_void, size: Size) -> *mut c_void {
    repalloc(pointer, size)
}

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
/*
 * Backend pfree() doesn't handle NULL pointers like the frontend's does; smooth
 * that over to reduce mental gymnastics. Avoid multiple evaluation of the macro
 * argument to avoid future hair-pulling.
 */
#[inline(always)]
unsafe fn FREE<T>(s: *mut T) {
    let __v: *mut c_void = s.cast::<c_void>();

    if !__v.is_null() {
        pfree(__v);
    }
}

/* #define jsonapi_appendStringInfo appendStringInfo */
macro_rules! jsonapi_appendStringInfo {
    ($($args:tt)+) => {
        appendStringInfo!($($args)+)
    };
}

/* #define jsonapi_appendBinaryStringInfo appendBinaryStringInfo */
#[inline(always)]
unsafe fn jsonapi_appendBinaryStringInfo(str: StringInfo, data: *const c_char, datalen: c_int) {
    appendBinaryStringInfo(str, data.cast::<c_void>(), datalen);
}

/* #define jsonapi_appendStringInfoChar appendStringInfoChar */
#[inline(always)]
unsafe fn jsonapi_appendStringInfoChar(str: StringInfo, ch: c_char) {
    appendStringInfoChar(str, ch);
}

/* #define jsonapi_appendStringInfoCharMacro appendStringInfoCharMacro */
#[inline(always)]
unsafe fn jsonapi_appendStringInfoCharMacro(str: StringInfo, ch: c_char) {
    appendStringInfoCharMacro(str, ch);
}

/* #define jsonapi_makeStringInfo makeStringInfo */
#[inline(always)]
unsafe fn jsonapi_makeStringInfo() -> StringInfo {
    makeStringInfo()
}

/* #define jsonapi_initStringInfo initStringInfo */
#[inline(always)]
unsafe fn jsonapi_initStringInfo(str: StringInfo) {
    initStringInfo(str);
}

/* #define jsonapi_resetStringInfo resetStringInfo */
#[inline(always)]
unsafe fn jsonapi_resetStringInfo(str: StringInfo) {
    resetStringInfo(str);
}

/* #define jsonapi_termStringInfo(s) pfree((s)->data) */
#[inline(always)]
unsafe fn jsonapi_termStringInfo(s: StringInfo) {
    pfree((*s).data.cast::<c_void>());
}

/* #define jsonapi_destroyStringInfo destroyStringInfo */
#[inline(always)]
unsafe fn jsonapi_destroyStringInfo(str: StringInfo) {
    destroyStringInfo(str);
}

/*
 * The context of the parser is maintained by the recursive descent
 * mechanism, but is passed explicitly to the error reporting routine
 * for better diagnostics.
 */
type JsonParseContext = c_uint; /* contexts of JSON parser */
const JSON_PARSE_VALUE: JsonParseContext = 0; /* expecting a value */
const JSON_PARSE_STRING: JsonParseContext = 1; /* expecting a string (for a field name) */
const JSON_PARSE_ARRAY_START: JsonParseContext = 2; /* saw '[', expecting value or ']' */
const JSON_PARSE_ARRAY_NEXT: JsonParseContext = 3; /* saw array element, expecting ',' or ']' */
const JSON_PARSE_OBJECT_START: JsonParseContext = 4; /* saw '{', expecting label or '}' */
const JSON_PARSE_OBJECT_LABEL: JsonParseContext = 5; /* saw object label, expecting ':' */
const JSON_PARSE_OBJECT_NEXT: JsonParseContext = 6; /* saw object value, expecting ',' or '}' */
const JSON_PARSE_OBJECT_COMMA: JsonParseContext = 7; /* saw object ',', expecting next label */
const JSON_PARSE_END: JsonParseContext = 8; /* saw the end of a document, expect nothing */

/*
 * Setup for table-driven parser.
 * These enums need to be separate from the JsonTokenType and from each other
 * so we can have all of them on the prediction stack, which consists of
 * tokens, non-terminals, and semantic action markers.
 */

/* enum JsonNonTerminal: its enumerators are int constants, as in C */
const JSON_NT_JSON: c_int = 32;
const JSON_NT_ARRAY_ELEMENTS: c_int = 33;
const JSON_NT_MORE_ARRAY_ELEMENTS: c_int = 34;
const JSON_NT_KEY_PAIRS: c_int = 35;
const JSON_NT_MORE_KEY_PAIRS: c_int = 36;

/* enum JsonParserSem */
const JSON_SEM_OSTART: c_int = 64;
const JSON_SEM_OEND: c_int = 65;
const JSON_SEM_ASTART: c_int = 66;
const JSON_SEM_AEND: c_int = 67;
const JSON_SEM_OFIELD_INIT: c_int = 68;
const JSON_SEM_OFIELD_START: c_int = 69;
const JSON_SEM_OFIELD_END: c_int = 70;
const JSON_SEM_AELEM_START: c_int = 71;
const JSON_SEM_AELEM_END: c_int = 72;
const JSON_SEM_SCALAR_INIT: c_int = 73;
const JSON_SEM_SCALAR_CALL: c_int = 74;

/*
 * struct containing the 3 stacks used in non-recursive parsing,
 * and the token and value for scalars that need to be preserved
 * across calls.
 *
 * typedef appears in jsonapi.h
 */
#[repr(C)]
struct JsonParserStack {
    stack_size: c_int,
    prediction: *mut c_char,
    pred_index: usize,
    /* these two are indexed by lex_level */
    fnames: *mut *mut c_char,
    fnull: *mut bool,
    scalar_tok: JsonTokenType,
    scalar_val: *mut c_char,
}

/* sizeof and offsetof as clang computes them for jsonapi.c, arm64 and x86-64 */
const _: () = {
    assert!(size_of::<JsonParserStack>() == 56);
    assert!(core::mem::offset_of!(JsonParserStack, prediction) == 8);
    assert!(core::mem::offset_of!(JsonParserStack, pred_index) == 16);
    assert!(core::mem::offset_of!(JsonParserStack, fnames) == 24);
    assert!(core::mem::offset_of!(JsonParserStack, fnull) == 32);
    assert!(core::mem::offset_of!(JsonParserStack, scalar_tok) == 40);
    assert!(core::mem::offset_of!(JsonParserStack, scalar_val) == 48);
};

/*
 * struct containing state used when there is a possible partial token at the
 * end of a json chunk when we are doing incremental parsing.
 *
 * typedef appears in jsonapi.h
 */
#[repr(C)]
struct JsonIncrementalState {
    started: bool,
    is_last_chunk: bool,
    partial_completed: bool,
    partial_token: StringInfoData, /* jsonapi_StrValType */
}

const _: () = {
    assert!(size_of::<JsonIncrementalState>() == 32);
    assert!(core::mem::offset_of!(JsonIncrementalState, is_last_chunk) == 1);
    assert!(core::mem::offset_of!(JsonIncrementalState, partial_completed) == 2);
    assert!(core::mem::offset_of!(JsonIncrementalState, partial_token) == 8);
};

/*
 * lex->pstack and lex->inc_state: the bindings' JsonLexContext points at
 * the opaque types of jsonapi.h; these give the structs defined above.
 */
#[inline(always)]
unsafe fn pstack_of(lex: *mut JsonLexContext) -> *mut JsonParserStack {
    (*lex).pstack.cast::<JsonParserStack>()
}

#[inline(always)]
unsafe fn inc_state_of(lex: *mut JsonLexContext) -> *mut JsonIncrementalState {
    (*lex).inc_state.cast::<JsonIncrementalState>()
}

/*
 * constants and macros used in the nonrecursive parser
 */
/* (int macros of the C, used only as array dimensions) */
const JSON_NUM_TERMINALS: usize = 13;
const JSON_NUM_NONTERMINALS: usize = 5;
const JSON_NT_OFFSET: c_int = JSON_NT_JSON;
/* for indexing the table */
/* #define OFS(NT) (NT) - JSON_NT_OFFSET */
#[inline(always)]
const fn OFS(NT: c_int) -> c_int {
    NT - JSON_NT_OFFSET
}
/* classify items we get off the stack */
/* #define IS_SEM(x) ((x) & 0x40) */
#[inline(always)]
fn IS_SEM(x: c_char) -> c_int {
    x as c_int & 0x40
}
/* #define IS_NT(x)  ((x) & 0x20) */
#[inline(always)]
fn IS_NT(x: c_char) -> c_int {
    x as c_int & 0x20
}

/*
 * These productions are stored in reverse order right to left so that when
 * they are pushed on the stack what we expect next is at the top of the stack.
 */
/* (static char[] in the C, never written: here immutable statics) */
static JSON_PROD_EPSILON: [c_char; 1] = [0]; /* epsilon - an empty production */

/* JSON -> string */
static JSON_PROD_SCALAR_STRING: [c_char; 4] = [
    JSON_SEM_SCALAR_CALL as c_char,
    JSON_TOKEN_STRING as c_char,
    JSON_SEM_SCALAR_INIT as c_char,
    0,
];

/* JSON -> number */
static JSON_PROD_SCALAR_NUMBER: [c_char; 4] = [
    JSON_SEM_SCALAR_CALL as c_char,
    JSON_TOKEN_NUMBER as c_char,
    JSON_SEM_SCALAR_INIT as c_char,
    0,
];

/* JSON -> 'true' */
static JSON_PROD_SCALAR_TRUE: [c_char; 4] = [
    JSON_SEM_SCALAR_CALL as c_char,
    JSON_TOKEN_TRUE as c_char,
    JSON_SEM_SCALAR_INIT as c_char,
    0,
];

/* JSON -> 'false' */
static JSON_PROD_SCALAR_FALSE: [c_char; 4] = [
    JSON_SEM_SCALAR_CALL as c_char,
    JSON_TOKEN_FALSE as c_char,
    JSON_SEM_SCALAR_INIT as c_char,
    0,
];

/* JSON -> 'null' */
static JSON_PROD_SCALAR_NULL: [c_char; 4] = [
    JSON_SEM_SCALAR_CALL as c_char,
    JSON_TOKEN_NULL as c_char,
    JSON_SEM_SCALAR_INIT as c_char,
    0,
];

/* JSON -> '{' KEY_PAIRS '}' */
static JSON_PROD_OBJECT: [c_char; 6] = [
    JSON_SEM_OEND as c_char,
    JSON_TOKEN_OBJECT_END as c_char,
    JSON_NT_KEY_PAIRS as c_char,
    JSON_TOKEN_OBJECT_START as c_char,
    JSON_SEM_OSTART as c_char,
    0,
];

/* JSON -> '[' ARRAY_ELEMENTS ']' */
static JSON_PROD_ARRAY: [c_char; 6] = [
    JSON_SEM_AEND as c_char,
    JSON_TOKEN_ARRAY_END as c_char,
    JSON_NT_ARRAY_ELEMENTS as c_char,
    JSON_TOKEN_ARRAY_START as c_char,
    JSON_SEM_ASTART as c_char,
    0,
];

/* ARRAY_ELEMENTS -> JSON MORE_ARRAY_ELEMENTS */
static JSON_PROD_ARRAY_ELEMENTS: [c_char; 5] = [
    JSON_NT_MORE_ARRAY_ELEMENTS as c_char,
    JSON_SEM_AELEM_END as c_char,
    JSON_NT_JSON as c_char,
    JSON_SEM_AELEM_START as c_char,
    0,
];

/* MORE_ARRAY_ELEMENTS -> ',' JSON MORE_ARRAY_ELEMENTS */
static JSON_PROD_MORE_ARRAY_ELEMENTS: [c_char; 6] = [
    JSON_NT_MORE_ARRAY_ELEMENTS as c_char,
    JSON_SEM_AELEM_END as c_char,
    JSON_NT_JSON as c_char,
    JSON_SEM_AELEM_START as c_char,
    JSON_TOKEN_COMMA as c_char,
    0,
];

/* KEY_PAIRS -> string ':' JSON MORE_KEY_PAIRS */
static JSON_PROD_KEY_PAIRS: [c_char; 8] = [
    JSON_NT_MORE_KEY_PAIRS as c_char,
    JSON_SEM_OFIELD_END as c_char,
    JSON_NT_JSON as c_char,
    JSON_SEM_OFIELD_START as c_char,
    JSON_TOKEN_COLON as c_char,
    JSON_TOKEN_STRING as c_char,
    JSON_SEM_OFIELD_INIT as c_char,
    0,
];

/* MORE_KEY_PAIRS -> ',' string ':'  JSON MORE_KEY_PAIRS */
static JSON_PROD_MORE_KEY_PAIRS: [c_char; 9] = [
    JSON_NT_MORE_KEY_PAIRS as c_char,
    JSON_SEM_OFIELD_END as c_char,
    JSON_NT_JSON as c_char,
    JSON_SEM_OFIELD_START as c_char,
    JSON_TOKEN_COLON as c_char,
    JSON_TOKEN_STRING as c_char,
    JSON_SEM_OFIELD_INIT as c_char,
    JSON_TOKEN_COMMA as c_char,
    0,
];

/*
 * Note: there are also epsilon productions for ARRAY_ELEMENTS,
 * MORE_ARRAY_ELEMENTS, KEY_PAIRS and MORE_KEY_PAIRS
 * They are all the same as none require any semantic actions.
 */

/*
 * Table connecting the productions with their director sets of
 * terminal symbols.
 * Any combination not specified here represents an error.
 */

#[repr(C)]
#[derive(Clone, Copy)]
struct td_entry {
    len: usize,
    prod: *mut c_char,
}

/* #define TD_ENTRY(PROD) { sizeof(PROD) - 1, (PROD) } */
const fn TD_ENTRY<const N: usize>(PROD: &'static [c_char; N]) -> td_entry {
    td_entry {
        len: size_of::<[c_char; N]>() - 1,
        prod: (PROD as *const [c_char; N]).cast::<c_char>().cast_mut(),
    }
}

/* the entries the C's initializer leaves out: { 0, NULL } */
const TD_ENTRY_NONE: td_entry = td_entry {
    len: 0,
    prod: null_mut(),
};

/* (static and never written in the C) */
static td_parser_table: StaticConst<[[td_entry; JSON_NUM_TERMINALS]; JSON_NUM_NONTERMINALS]> =
    StaticConst({
        let mut t = [[TD_ENTRY_NONE; JSON_NUM_TERMINALS]; JSON_NUM_NONTERMINALS];

        /* JSON */
        t[OFS(JSON_NT_JSON) as usize][JSON_TOKEN_STRING as usize] =
            TD_ENTRY(&JSON_PROD_SCALAR_STRING);
        t[OFS(JSON_NT_JSON) as usize][JSON_TOKEN_NUMBER as usize] =
            TD_ENTRY(&JSON_PROD_SCALAR_NUMBER);
        t[OFS(JSON_NT_JSON) as usize][JSON_TOKEN_TRUE as usize] = TD_ENTRY(&JSON_PROD_SCALAR_TRUE);
        t[OFS(JSON_NT_JSON) as usize][JSON_TOKEN_FALSE as usize] =
            TD_ENTRY(&JSON_PROD_SCALAR_FALSE);
        t[OFS(JSON_NT_JSON) as usize][JSON_TOKEN_NULL as usize] = TD_ENTRY(&JSON_PROD_SCALAR_NULL);
        t[OFS(JSON_NT_JSON) as usize][JSON_TOKEN_ARRAY_START as usize] = TD_ENTRY(&JSON_PROD_ARRAY);
        t[OFS(JSON_NT_JSON) as usize][JSON_TOKEN_OBJECT_START as usize] =
            TD_ENTRY(&JSON_PROD_OBJECT);
        /* ARRAY_ELEMENTS */
        t[OFS(JSON_NT_ARRAY_ELEMENTS) as usize][JSON_TOKEN_ARRAY_START as usize] =
            TD_ENTRY(&JSON_PROD_ARRAY_ELEMENTS);
        t[OFS(JSON_NT_ARRAY_ELEMENTS) as usize][JSON_TOKEN_OBJECT_START as usize] =
            TD_ENTRY(&JSON_PROD_ARRAY_ELEMENTS);
        t[OFS(JSON_NT_ARRAY_ELEMENTS) as usize][JSON_TOKEN_STRING as usize] =
            TD_ENTRY(&JSON_PROD_ARRAY_ELEMENTS);
        t[OFS(JSON_NT_ARRAY_ELEMENTS) as usize][JSON_TOKEN_NUMBER as usize] =
            TD_ENTRY(&JSON_PROD_ARRAY_ELEMENTS);
        t[OFS(JSON_NT_ARRAY_ELEMENTS) as usize][JSON_TOKEN_TRUE as usize] =
            TD_ENTRY(&JSON_PROD_ARRAY_ELEMENTS);
        t[OFS(JSON_NT_ARRAY_ELEMENTS) as usize][JSON_TOKEN_FALSE as usize] =
            TD_ENTRY(&JSON_PROD_ARRAY_ELEMENTS);
        t[OFS(JSON_NT_ARRAY_ELEMENTS) as usize][JSON_TOKEN_NULL as usize] =
            TD_ENTRY(&JSON_PROD_ARRAY_ELEMENTS);
        t[OFS(JSON_NT_ARRAY_ELEMENTS) as usize][JSON_TOKEN_ARRAY_END as usize] =
            TD_ENTRY(&JSON_PROD_EPSILON);
        /* MORE_ARRAY_ELEMENTS */
        t[OFS(JSON_NT_MORE_ARRAY_ELEMENTS) as usize][JSON_TOKEN_COMMA as usize] =
            TD_ENTRY(&JSON_PROD_MORE_ARRAY_ELEMENTS);
        t[OFS(JSON_NT_MORE_ARRAY_ELEMENTS) as usize][JSON_TOKEN_ARRAY_END as usize] =
            TD_ENTRY(&JSON_PROD_EPSILON);
        /* KEY_PAIRS */
        t[OFS(JSON_NT_KEY_PAIRS) as usize][JSON_TOKEN_STRING as usize] =
            TD_ENTRY(&JSON_PROD_KEY_PAIRS);
        t[OFS(JSON_NT_KEY_PAIRS) as usize][JSON_TOKEN_OBJECT_END as usize] =
            TD_ENTRY(&JSON_PROD_EPSILON);
        /* MORE_KEY_PAIRS */
        t[OFS(JSON_NT_MORE_KEY_PAIRS) as usize][JSON_TOKEN_COMMA as usize] =
            TD_ENTRY(&JSON_PROD_MORE_KEY_PAIRS);
        t[OFS(JSON_NT_MORE_KEY_PAIRS) as usize][JSON_TOKEN_OBJECT_END as usize] =
            TD_ENTRY(&JSON_PROD_EPSILON);
        t
    });

/*
 * td_parser_table[nt][t], read through a pointer as the C's subscripts do
 * (the callers' indexes are in range by construction, as in the C; see
 * pg_parse_json_incremental).
 */
#[inline(always)]
unsafe fn td_parser_table_at(nt: c_int, t: JsonTokenType) -> td_entry {
    *(&raw const td_parser_table.0)
        .cast::<td_entry>()
        .offset(nt as isize * JSON_NUM_TERMINALS as isize + t as isize)
}

/* the GOAL production. Not stored in the table, but will be the initial contents of the prediction stack */
static JSON_PROD_GOAL: [c_char; 3] = [JSON_TOKEN_END as c_char, JSON_NT_JSON as c_char, 0];

/* the null action object used for pure validation */
#[unsafe(no_mangle)]
pub static nullSemAction: StaticConst<JsonSemAction> = StaticConst(JsonSemAction {
    semstate: null_mut(),
    object_start: None,
    object_end: None,
    array_start: None,
    array_end: None,
    object_field_start: None,
    object_field_end: None,
    array_element_start: None,
    array_element_end: None,
    scalar: None,
});

/* nullSemAction has the type the bindings declare */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: *const JsonSemAction = &raw const pg_sys::nullSemAction;
        let _: *const JsonSemAction = &raw const nullSemAction.0;
    }
};

/* sentinels used for out-of-memory conditions */
/* (only their addresses are used: nothing in the server's build returns them) */
static mut failed_oom: JsonLexContext = unsafe { core::mem::zeroed() };
static mut failed_inc_oom: JsonIncrementalState = unsafe { core::mem::zeroed() };

/* Parser support routines */

/*
 * lex_peek
 *
 * what is the current look_ahead token?
 */
#[inline(always)]
unsafe fn lex_peek(lex: *mut JsonLexContext) -> JsonTokenType {
    (*lex).token_type
}

/*
 * lex_expect
 *
 * move the lexer to the next token if the current look_ahead token matches
 * the parameter token. Otherwise, report an error.
 */
#[inline(always)]
unsafe fn lex_expect(
    ctx: JsonParseContext,
    lex: *mut JsonLexContext,
    token: JsonTokenType,
) -> JsonParseErrorType {
    if lex_peek(lex) == token {
        json_lex(lex)
    } else {
        report_parse_error(ctx, lex)
    }
}

/* chars to consider as part of an alphanumeric token */
/*
 * #define JSON_ALPHANUMERIC_CHAR(c)  \
 *	(((c) >= 'a' && (c) <= 'z') || \
 *	 ((c) >= 'A' && (c) <= 'Z') || \
 *	 ((c) >= '0' && (c) <= '9') || \
 *	 (c) == '_' || \
 *	 IS_HIGHBIT_SET(c))
 */
#[inline(always)]
fn JSON_ALPHANUMERIC_CHAR(c: c_char) -> bool {
    (c >= b'a' as c_char && c <= b'z' as c_char)
        || (c >= b'A' as c_char && c <= b'Z' as c_char)
        || (c >= b'0' as c_char && c <= b'9' as c_char)
        || c == b'_' as c_char
        || IS_HIGHBIT_SET(c) != 0
}

/*
 * Utility function to check if a string is a valid JSON number.
 *
 * str is of length len, and need not be null-terminated.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn IsValidJsonNumber(str: *const c_char, len: usize) -> bool {
    let mut numeric_error: bool = false;
    let mut total_len: usize = 0;
    let mut dummy_lex: JsonLexContext = core::mem::zeroed();

    /* if (len <= 0): len is a usize */
    if len == 0 {
        return false;
    }

    /*
     * json_lex_number expects a leading  '-' to have been eaten already.
     *
     * having to cast away the constness of str is ugly, but there's not much
     * easy alternative.
     */
    if *str == b'-' as c_char {
        dummy_lex.input = str.add(1);
        dummy_lex.input_length = len - 1;
    } else {
        dummy_lex.input = str;
        dummy_lex.input_length = len;
    }

    dummy_lex.token_start = dummy_lex.input;

    json_lex_number(
        &raw mut dummy_lex,
        dummy_lex.input,
        &raw mut numeric_error,
        &raw mut total_len,
    );

    (!numeric_error) && (total_len == dummy_lex.input_length)
}

/*
 * makeJsonLexContextCstringLen
 *		Initialize the given JsonLexContext object, or create one
 *
 * If a valid 'lex' pointer is given, it is initialized.  This can
 * be used for stack-allocated structs, saving overhead.  If NULL is
 * given, a new struct is allocated.
 *
 * If need_escapes is true, ->strval stores the unescaped lexemes.
 * Unescaping is expensive, so only request it when necessary.
 *
 * If need_escapes is true or lex was given as NULL, then caller is
 * responsible for freeing the returned struct, either by calling
 * freeJsonLexContext() or (in backend environment) via memory context
 * cleanup.
 *
 * In shlib code, any out-of-memory failures will be deferred to time
 * of use; this function is guaranteed to return a valid JsonLexContext.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn makeJsonLexContextCstringLen(
    mut lex: *mut JsonLexContext,
    json: *const c_char,
    len: usize,
    encoding: c_int,
    need_escapes: bool,
) -> *mut JsonLexContext {
    if lex.is_null() {
        lex = ALLOC0(size_of::<JsonLexContext>()).cast::<JsonLexContext>();
        if lex.is_null() {
            return &raw mut failed_oom;
        }
        (*lex).flags |= JSONLEX_FREE_STRUCT as uint32;
    } else {
        memset(lex.cast::<c_void>(), 0, size_of::<JsonLexContext>());
    }

    (*lex).errormsg = null_mut();
    /* lex->input = lex->token_terminator = lex->line_start = json; */
    (*lex).line_start = json;
    (*lex).token_terminator = json;
    (*lex).input = json;
    (*lex).line_number = 1;
    (*lex).input_length = len;
    (*lex).input_encoding = encoding;
    (*lex).need_escapes = need_escapes;
    if need_escapes {
        /*
         * This call can fail in shlib code. We defer error handling to time
         * of use (json_lex_string()) since we might not need to parse any
         * strings anyway.
         */
        (*lex).strval = jsonapi_makeStringInfo();
        (*lex).flags |= JSONLEX_FREE_STRVAL as uint32;
    }

    lex
}

/*
 * Allocates the internal bookkeeping structures for incremental parsing. This
 * can only fail in-band with shlib code.
 */
/* (int macros of the C) */
const JS_STACK_CHUNK_SIZE: c_int = 64;
const JS_MAX_PROD_LEN: c_int = 10; /* more than we need */
/* hard coded for now - this is a REALLY high number */
const JSON_TD_MAX_STACK: c_int = 6400;
unsafe fn allocate_incremental_state(lex: *mut JsonLexContext) -> bool {
    let pstack: *mut c_void;
    let prediction: *mut c_void;
    let fnames: *mut c_void;
    let fnull: *mut c_void;

    (*lex).inc_state =
        ALLOC0(size_of::<JsonIncrementalState>()).cast::<pg_sys::JsonIncrementalState>();
    pstack = ALLOC0(size_of::<JsonParserStack>());
    prediction = ALLOC((JS_STACK_CHUNK_SIZE * JS_MAX_PROD_LEN) as Size);
    fnames = ALLOC(JS_STACK_CHUNK_SIZE as Size * size_of::<*mut c_char>());
    fnull = ALLOC(JS_STACK_CHUNK_SIZE as Size * size_of::<bool>());

    // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

    jsonapi_initStringInfo(&raw mut (*inc_state_of(lex)).partial_token);
    (*lex).pstack = pstack.cast::<pg_sys::JsonParserStack>();
    (*pstack_of(lex)).stack_size = JS_STACK_CHUNK_SIZE;
    (*pstack_of(lex)).prediction = prediction.cast::<c_char>();
    (*pstack_of(lex)).fnames = fnames.cast::<*mut c_char>();
    (*pstack_of(lex)).fnull = fnull.cast::<bool>();

    /*
     * fnames between 0 and lex_level must always be defined so that
     * freeJsonLexContext() can handle them safely. inc/dec_lex_level() handle
     * the rest.
     */
    Assert!((*lex).lex_level == 0);
    *(*pstack_of(lex)).fnames.add(0) = null_mut();

    (*lex).incremental = true;
    true
}

/*
 * makeJsonLexContextIncremental
 *
 * Similar to above but set up for use in incremental parsing. That means we
 * need explicit stacks for predictions, field names and null indicators, but
 * we don't need the input, that will be handed in bit by bit to the
 * parse routine. We also need an accumulator for partial tokens in case
 * the boundary between chunks happens to fall in the middle of a token.
 *
 * In shlib code, any out-of-memory failures will be deferred to time of use;
 * this function is guaranteed to return a valid JsonLexContext.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn makeJsonLexContextIncremental(
    mut lex: *mut JsonLexContext,
    encoding: c_int,
    need_escapes: bool,
) -> *mut JsonLexContext {
    if lex.is_null() {
        lex = ALLOC0(size_of::<JsonLexContext>()).cast::<JsonLexContext>();
        if lex.is_null() {
            return &raw mut failed_oom;
        }

        (*lex).flags |= JSONLEX_FREE_STRUCT as uint32;
    } else {
        memset(lex.cast::<c_void>(), 0, size_of::<JsonLexContext>());
    }

    (*lex).line_number = 1;
    (*lex).input_encoding = encoding;

    if !allocate_incremental_state(lex) {
        if (*lex).flags & JSONLEX_FREE_STRUCT as uint32 != 0 {
            FREE(lex);
            return &raw mut failed_oom;
        }

        /* lex->inc_state tracks the OOM failure; we can return here. */
        return lex;
    }

    (*lex).need_escapes = need_escapes;
    if need_escapes {
        /*
         * This call can fail in shlib code. We defer error handling to time
         * of use (json_lex_string()) since we might not need to parse any
         * strings anyway.
         */
        (*lex).strval = jsonapi_makeStringInfo();
        (*lex).flags |= JSONLEX_FREE_STRVAL as uint32;
    }

    lex
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn setJsonLexContextOwnsTokens(
    lex: *mut JsonLexContext,
    owned_by_context: bool,
) {
    if (*lex).incremental && (*inc_state_of(lex)).started {
        /*
         * Switching this flag after parsing has already started is a
         * programming error.
         */
        Assert!(false);
        return;
    }

    if owned_by_context {
        (*lex).flags |= JSONLEX_CTX_OWNS_TOKENS as uint32;
    } else {
        (*lex).flags &= (!JSONLEX_CTX_OWNS_TOKENS) as uint32;
    }
}

#[inline(always)]
unsafe fn inc_lex_level(lex: *mut JsonLexContext) -> bool {
    if (*lex).incremental && ((*lex).lex_level + 1) >= (*pstack_of(lex)).stack_size {
        let new_stack_size: usize;
        let new_prediction: *mut c_char;
        let new_fnames: *mut *mut c_char;
        let new_fnull: *mut bool;

        new_stack_size = ((*pstack_of(lex)).stack_size + JS_STACK_CHUNK_SIZE) as usize;

        new_prediction = REALLOC(
            (*pstack_of(lex)).prediction.cast::<c_void>(),
            new_stack_size * JS_MAX_PROD_LEN as usize,
        )
        .cast::<c_char>();
        // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
        (*pstack_of(lex)).prediction = new_prediction;

        new_fnames = REALLOC(
            (*pstack_of(lex)).fnames.cast::<c_void>(),
            new_stack_size * size_of::<*mut c_char>(),
        )
        .cast::<*mut c_char>();
        // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
        (*pstack_of(lex)).fnames = new_fnames;

        new_fnull = REALLOC(
            (*pstack_of(lex)).fnull.cast::<c_void>(),
            new_stack_size * size_of::<bool>(),
        )
        .cast::<bool>();
        // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
        (*pstack_of(lex)).fnull = new_fnull;

        (*pstack_of(lex)).stack_size = new_stack_size as c_int;
    }

    (*lex).lex_level += 1;

    if (*lex).incremental {
        /*
         * Ensure freeJsonLexContext() remains safe even if no fname is
         * assigned at this level.
         */
        *(*pstack_of(lex)).fnames.offset((*lex).lex_level as isize) = null_mut();
    }

    true
}

#[inline(always)]
unsafe fn dec_lex_level(lex: *mut JsonLexContext) {
    set_fname(lex, null_mut()); /* free the current level's fname, if needed */
    (*lex).lex_level -= 1;
}

#[inline(always)]
unsafe fn push_prediction(pstack: *mut JsonParserStack, entry: td_entry) {
    memcpy(
        (*pstack)
            .prediction
            .add((*pstack).pred_index)
            .cast::<c_void>(),
        entry.prod.cast::<c_void>(),
        entry.len,
    );
    (*pstack).pred_index += entry.len;
}

#[inline(always)]
unsafe fn pop_prediction(pstack: *mut JsonParserStack) -> c_char {
    Assert!((*pstack).pred_index > 0);
    (*pstack).pred_index -= 1;
    *(*pstack).prediction.add((*pstack).pred_index)
}

#[inline(always)]
unsafe fn next_prediction(pstack: *mut JsonParserStack) -> c_char {
    Assert!((*pstack).pred_index > 0);
    *(*pstack).prediction.add((*pstack).pred_index - 1)
}

#[inline(always)]
unsafe fn have_prediction(pstack: *mut JsonParserStack) -> bool {
    (*pstack).pred_index > 0
}

#[inline(always)]
unsafe fn set_fname(lex: *mut JsonLexContext, fname: *mut c_char) {
    if (*lex).flags & JSONLEX_CTX_OWNS_TOKENS as uint32 != 0 {
        /*
         * Don't leak prior fnames. If one hasn't been assigned yet,
         * inc_lex_level ensured that it's NULL (and therefore safe to free).
         */
        FREE(*(*pstack_of(lex)).fnames.offset((*lex).lex_level as isize));
    }

    *(*pstack_of(lex)).fnames.offset((*lex).lex_level as isize) = fname;
}

#[inline(always)]
unsafe fn get_fname(lex: *mut JsonLexContext) -> *mut c_char {
    *(*pstack_of(lex)).fnames.offset((*lex).lex_level as isize)
}

#[inline(always)]
unsafe fn set_fnull(lex: *mut JsonLexContext, fnull: bool) {
    *(*pstack_of(lex)).fnull.offset((*lex).lex_level as isize) = fnull;
}

#[inline(always)]
unsafe fn get_fnull(lex: *mut JsonLexContext) -> bool {
    *(*pstack_of(lex)).fnull.offset((*lex).lex_level as isize)
}

/*
 * Free memory in a JsonLexContext.
 *
 * There's no need for this if a *lex pointer was given when the object was
 * made, need_escapes was false, and json_errdetail() was not called; or if (in
 * backend environment) a memory context delete/reset is imminent.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn freeJsonLexContext(lex: *mut JsonLexContext) {
    static empty: StaticConst<JsonLexContext> = StaticConst(unsafe { core::mem::zeroed() });

    if lex.is_null() || lex == &raw mut failed_oom {
        return;
    }

    if (*lex).flags & JSONLEX_FREE_STRVAL as uint32 != 0 {
        jsonapi_destroyStringInfo((*lex).strval);
    }

    if !(*lex).errormsg.is_null() {
        jsonapi_destroyStringInfo((*lex).errormsg);
    }

    if (*lex).incremental {
        jsonapi_termStringInfo(&raw mut (*inc_state_of(lex)).partial_token);
        FREE((*lex).inc_state);
        FREE((*pstack_of(lex)).prediction);

        if (*lex).flags & JSONLEX_CTX_OWNS_TOKENS as uint32 != 0 {
            let mut i: c_int;

            /* Clean up any tokens that were left behind. */
            i = 0;
            while i <= (*lex).lex_level {
                FREE(*(*pstack_of(lex)).fnames.offset(i as isize));
                i += 1;
            }
        }

        FREE((*pstack_of(lex)).fnames);
        FREE((*pstack_of(lex)).fnull);
        FREE((*pstack_of(lex)).scalar_val);
        FREE((*lex).pstack);
    }

    if (*lex).flags & JSONLEX_FREE_STRUCT as uint32 != 0 {
        FREE(lex);
    } else {
        *lex = empty.0;
    }
}

/*
 * pg_parse_json
 *
 * Publicly visible entry point for the JSON parser.
 *
 * lex is a lexing context, set up for the json to be processed by calling
 * makeJsonLexContext(). sem is a structure of function pointers to semantic
 * action routines to be called at appropriate spots during parsing, and a
 * pointer to a state object to be passed to those routines.
 *
 * If FORCE_JSON_PSTACK is defined then the routine will call the non-recursive
 * JSON parser. This is a useful way to validate that it's doing the right
 * thing at least for non-incremental cases. If this is on we expect to see
 * regression diffs relating to error messages about stack depth, but no
 * other differences.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_parse_json(
    lex: *mut JsonLexContext,
    sem: *const JsonSemAction,
) -> JsonParseErrorType {
    #[cfg(FORCE_JSON_PSTACK)]
    {
        /*
         * We don't need partial token processing, there is only one chunk. But we
         * still need to init the partial token string so that freeJsonLexContext
         * works, so perform the full incremental initialization.
         */
        if !allocate_incremental_state(lex) {
            return JSON_OUT_OF_MEMORY;
        }

        pg_parse_json_incremental(lex, sem, (*lex).input, (*lex).input_length, true)
    }

    #[cfg(not(FORCE_JSON_PSTACK))]
    {
        let tok: JsonTokenType;
        let mut result: JsonParseErrorType;

        if lex == &raw mut failed_oom {
            return JSON_OUT_OF_MEMORY;
        }
        if (*lex).incremental {
            return JSON_INVALID_LEXER_TYPE;
        }

        /* get the initial token */
        result = json_lex(lex);
        if result != JSON_SUCCESS {
            return result;
        }

        tok = lex_peek(lex);

        /* parse by recursive descent */
        result = match tok {
            JSON_TOKEN_OBJECT_START => parse_object(lex, sem),
            JSON_TOKEN_ARRAY_START => parse_array(lex, sem),
            _ => parse_scalar(lex, sem), /* json can be a bare scalar */
        };

        if result == JSON_SUCCESS {
            result = lex_expect(JSON_PARSE_END, lex, JSON_TOKEN_END);
        }

        result
    }
}

/*
 * json_count_array_elements
 *
 * Returns number of array elements in lex context at start of array token
 * until end of array token at same nesting level.
 *
 * Designed to be called from array_start routines.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_count_array_elements(
    lex: *mut JsonLexContext,
    elements: *mut c_int,
) -> JsonParseErrorType {
    let mut copylex: JsonLexContext = core::mem::zeroed(); /* uninitialized in the C */
    let mut count: c_int;
    let mut result: JsonParseErrorType;

    if lex == &raw mut failed_oom {
        return JSON_OUT_OF_MEMORY;
    }

    /*
     * It's safe to do this with a shallow copy because the lexical routines
     * don't scribble on the input. They do scribble on the other pointers
     * etc, so doing this with a copy makes that safe.
     */
    memcpy(
        (&raw mut copylex).cast::<c_void>(),
        lex.cast::<c_void>(),
        size_of::<JsonLexContext>(),
    );
    copylex.need_escapes = false; /* not interested in values here */
    copylex.lex_level += 1;

    count = 0;
    result = lex_expect(
        JSON_PARSE_ARRAY_START,
        &raw mut copylex,
        JSON_TOKEN_ARRAY_START,
    );
    if result != JSON_SUCCESS {
        return result;
    }
    if lex_peek(&raw mut copylex) != JSON_TOKEN_ARRAY_END {
        loop {
            count = count.wrapping_add(1);
            result = parse_array_element(&raw mut copylex, &raw const nullSemAction.0);
            if result != JSON_SUCCESS {
                return result;
            }
            if copylex.token_type != JSON_TOKEN_COMMA {
                break;
            }
            result = json_lex(&raw mut copylex);
            if result != JSON_SUCCESS {
                return result;
            }
        }
    }
    result = lex_expect(
        JSON_PARSE_ARRAY_NEXT,
        &raw mut copylex,
        JSON_TOKEN_ARRAY_END,
    );
    if result != JSON_SUCCESS {
        return result;
    }

    *elements = count;
    JSON_SUCCESS
}

/*
 * pg_parse_json_incremental
 *
 * Routine for incremental parsing of json. This uses the non-recursive top
 * down method of the Dragon Book Algorithm 4.3. It's somewhat slower than
 * the Recursive Descent pattern used above, so we only use it for incremental
 * parsing of JSON.
 *
 * The lexing context needs to be set up by a call to
 * makeJsonLexContextIncremental(). sem is a structure of function pointers
 * to semantic action routines, which should function exactly as those used
 * in the recursive descent parser.
 *
 * This routine can be called repeatedly with chunks of JSON. On the final
 * chunk is_last must be set to true. len is the length of the json chunk,
 * which does not need to be null terminated.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_parse_json_incremental(
    lex: *mut JsonLexContext,
    sem: *const JsonSemAction,
    json: *const c_char,
    len: usize,
    is_last: bool,
) -> JsonParseErrorType {
    let mut tok: JsonTokenType;
    let mut result: JsonParseErrorType;
    #[allow(unused_assignments)] /* the C's initializer, never read */
    let mut ctx: JsonParseContext = JSON_PARSE_VALUE;
    let pstack: *mut JsonParserStack = pstack_of(lex);

    if lex == &raw mut failed_oom || (*lex).inc_state == (&raw mut failed_inc_oom).cast() {
        return JSON_OUT_OF_MEMORY;
    }
    if !(*lex).incremental {
        return JSON_INVALID_LEXER_TYPE;
    }

    /* lex->input = lex->token_terminator = lex->line_start = json; */
    (*lex).line_start = json;
    (*lex).token_terminator = json;
    (*lex).input = json;
    (*lex).input_length = len;
    (*inc_state_of(lex)).is_last_chunk = is_last;
    (*inc_state_of(lex)).started = true;

    /* get the initial token */
    result = json_lex(lex);
    if result != JSON_SUCCESS {
        return result;
    }

    tok = lex_peek(lex);

    /* use prediction stack for incremental parsing */

    if !have_prediction(pstack) {
        let goal: td_entry = TD_ENTRY(&JSON_PROD_GOAL);

        push_prediction(pstack, goal);
    }

    while have_prediction(pstack) {
        let top: c_char = pop_prediction(pstack);
        let entry: td_entry;

        /*
         * these first two branches are the guts of the Table Driven method
         */
        if top as JsonTokenType == tok {
            /*
             * tok can only be a terminal symbol, so top must be too. the
             * token matches the top of the stack, so get the next token.
             */
            if tok < JSON_TOKEN_END {
                result = json_lex(lex);
                if result != JSON_SUCCESS {
                    return result;
                }
                tok = lex_peek(lex);
            }
        } else if IS_NT(top) != 0 && {
            /* (a non-terminal is 32 to 36, and tok is at most JSON_TOKEN_END) */
            entry = td_parser_table_at(OFS(top as c_int), tok);
            !entry.prod.is_null()
        } {
            /*
             * the token is in the director set for a production of the
             * non-terminal at the top of the stack, so push the reversed RHS
             * of the production onto the stack.
             */
            push_prediction(pstack, entry);
        } else if IS_SEM(top) != 0 {
            /*
             * top is a semantic action marker, so take action accordingly.
             * It's important to have these markers in the prediction stack
             * before any token they might need so we don't advance the token
             * prematurely. Note in a couple of cases we need to do something
             * both before and after the token.
             */
            match top as c_int {
                JSON_SEM_OSTART => {
                    let ostart: json_struct_action = (*sem).object_start;

                    if (*lex).lex_level >= JSON_TD_MAX_STACK {
                        return JSON_NESTING_TOO_DEEP;
                    }

                    if ostart.is_some() {
                        result = ostart.unwrap_unchecked()((*sem).semstate);
                        if result != JSON_SUCCESS {
                            return result;
                        }
                    }

                    if !inc_lex_level(lex) {
                        return JSON_OUT_OF_MEMORY;
                    }
                }
                JSON_SEM_OEND => {
                    let oend: json_struct_action = (*sem).object_end;

                    dec_lex_level(lex);
                    if oend.is_some() {
                        result = oend.unwrap_unchecked()((*sem).semstate);
                        if result != JSON_SUCCESS {
                            return result;
                        }
                    }
                }
                JSON_SEM_ASTART => {
                    let astart: json_struct_action = (*sem).array_start;

                    if (*lex).lex_level >= JSON_TD_MAX_STACK {
                        return JSON_NESTING_TOO_DEEP;
                    }

                    if astart.is_some() {
                        result = astart.unwrap_unchecked()((*sem).semstate);
                        if result != JSON_SUCCESS {
                            return result;
                        }
                    }

                    if !inc_lex_level(lex) {
                        return JSON_OUT_OF_MEMORY;
                    }
                }
                JSON_SEM_AEND => {
                    let aend: json_struct_action = (*sem).array_end;

                    dec_lex_level(lex);
                    if aend.is_some() {
                        result = aend.unwrap_unchecked()((*sem).semstate);
                        if result != JSON_SUCCESS {
                            return result;
                        }
                    }
                }
                JSON_SEM_OFIELD_INIT => {
                    /*
                     * all we do here is save out the field name. We have
                     * to wait to get past the ':' to see if the next
                     * value is null so we can call the semantic routine
                     */
                    let mut fname: *mut c_char = null_mut();
                    let ostart: json_ofield_action = (*sem).object_field_start;
                    let oend: json_ofield_action = (*sem).object_field_end;

                    if (ostart.is_some() || oend.is_some()) && (*lex).need_escapes {
                        fname = STRDUP((*(*lex).strval).data);
                        if fname.is_null() {
                            return JSON_OUT_OF_MEMORY;
                        }
                    }
                    set_fname(lex, fname);
                }
                JSON_SEM_OFIELD_START => {
                    /*
                     * the current token should be the first token of the
                     * value
                     */
                    let isnull: bool = tok == JSON_TOKEN_NULL;
                    let ostart: json_ofield_action = (*sem).object_field_start;

                    set_fnull(lex, isnull);

                    if ostart.is_some() {
                        let fname: *mut c_char = get_fname(lex);

                        result = ostart.unwrap_unchecked()((*sem).semstate, fname, isnull);
                        if result != JSON_SUCCESS {
                            return result;
                        }
                    }
                }
                JSON_SEM_OFIELD_END => {
                    let oend: json_ofield_action = (*sem).object_field_end;

                    if oend.is_some() {
                        let fname: *mut c_char = get_fname(lex);
                        let isnull: bool = get_fnull(lex);

                        result = oend.unwrap_unchecked()((*sem).semstate, fname, isnull);
                        if result != JSON_SUCCESS {
                            return result;
                        }
                    }
                }
                JSON_SEM_AELEM_START => {
                    let astart: json_aelem_action = (*sem).array_element_start;
                    let isnull: bool = tok == JSON_TOKEN_NULL;

                    set_fnull(lex, isnull);

                    if astart.is_some() {
                        result = astart.unwrap_unchecked()((*sem).semstate, isnull);
                        if result != JSON_SUCCESS {
                            return result;
                        }
                    }
                }
                JSON_SEM_AELEM_END => {
                    let aend: json_aelem_action = (*sem).array_element_end;

                    if aend.is_some() {
                        let isnull: bool = get_fnull(lex);

                        result = aend.unwrap_unchecked()((*sem).semstate, isnull);
                        if result != JSON_SUCCESS {
                            return result;
                        }
                    }
                }
                JSON_SEM_SCALAR_INIT => {
                    let sfunc: json_scalar_action = (*sem).scalar;

                    (*pstack).scalar_val = null_mut();

                    if sfunc.is_some() {
                        /*
                         * extract the de-escaped string value, or the raw
                         * lexeme
                         */
                        /*
                         * XXX copied from RD parser but looks like a
                         * buglet
                         */
                        if tok == JSON_TOKEN_STRING {
                            if (*lex).need_escapes {
                                (*pstack).scalar_val = STRDUP((*(*lex).strval).data);
                                if (*pstack).scalar_val.is_null() {
                                    return JSON_OUT_OF_MEMORY;
                                }
                            }
                        } else {
                            let tlen: isize = /* ptrdiff_t */
                                (*lex).token_terminator.offset_from((*lex).token_start);

                            (*pstack).scalar_val =
                                ALLOC((tlen.wrapping_add(1)) as Size).cast::<c_char>();
                            if (*pstack).scalar_val.is_null() {
                                return JSON_OUT_OF_MEMORY;
                            }

                            memcpy(
                                (*pstack).scalar_val.cast::<c_void>(),
                                (*lex).token_start.cast::<c_void>(),
                                tlen as usize,
                            );
                            *(*pstack).scalar_val.offset(tlen) = b'\0' as c_char;
                        }
                        (*pstack).scalar_tok = tok;
                    }
                }
                JSON_SEM_SCALAR_CALL => {
                    /*
                     * We'd like to be able to get rid of this business of
                     * two bits of scalar action, but we can't. It breaks
                     * certain semantic actions which expect that when
                     * called the lexer has consumed the item. See for
                     * example get_scalar() in jsonfuncs.c.
                     */
                    let sfunc: json_scalar_action = (*sem).scalar;

                    if sfunc.is_some() {
                        result = sfunc.unwrap_unchecked()(
                            (*sem).semstate,
                            (*pstack).scalar_val,
                            (*pstack).scalar_tok,
                        );

                        /*
                         * Either ownership of the token passed to the
                         * callback, or we need to free it now. Either
                         * way, clear our pointer to it so it doesn't get
                         * freed in the future.
                         */
                        if (*lex).flags & JSONLEX_CTX_OWNS_TOKENS as uint32 != 0 {
                            FREE((*pstack).scalar_val);
                        }
                        (*pstack).scalar_val = null_mut();

                        if result != JSON_SUCCESS {
                            return result;
                        }
                    }
                }
                _ => { /* should not happen */ }
            }
        } else {
            /* the case labels below that are non-terminals, as JsonTokenType values */
            const NT_MORE_ARRAY_ELEMENTS: JsonTokenType =
                JSON_NT_MORE_ARRAY_ELEMENTS as JsonTokenType;
            const NT_ARRAY_ELEMENTS: JsonTokenType = JSON_NT_ARRAY_ELEMENTS as JsonTokenType;
            const NT_MORE_KEY_PAIRS: JsonTokenType = JSON_NT_MORE_KEY_PAIRS as JsonTokenType;
            const NT_KEY_PAIRS: JsonTokenType = JSON_NT_KEY_PAIRS as JsonTokenType;

            /*
             * The token didn't match the stack top if it's a terminal nor a
             * production for the stack top if it's a non-terminal.
             *
             * Various cases here are Asserted to be not possible, as the
             * token would not appear at the top of the prediction stack
             * unless the lookahead matched.
             */
            /* (switch (top): every label is a non-negative int) */
            match top as JsonTokenType {
                JSON_TOKEN_STRING => {
                    if next_prediction(pstack) as JsonTokenType == JSON_TOKEN_COLON {
                        ctx = JSON_PARSE_STRING;
                    } else {
                        Assert!(false);
                        ctx = JSON_PARSE_VALUE;
                    }
                }
                JSON_TOKEN_NUMBER
                | JSON_TOKEN_TRUE
                | JSON_TOKEN_FALSE
                | JSON_TOKEN_NULL
                | JSON_TOKEN_ARRAY_START
                | JSON_TOKEN_OBJECT_START => {
                    Assert!(false);
                    ctx = JSON_PARSE_VALUE;
                }
                JSON_TOKEN_ARRAY_END => {
                    Assert!(false);
                    ctx = JSON_PARSE_ARRAY_NEXT;
                }
                JSON_TOKEN_OBJECT_END => {
                    Assert!(false);
                    ctx = JSON_PARSE_OBJECT_NEXT;
                }
                JSON_TOKEN_COMMA => {
                    Assert!(false);
                    if next_prediction(pstack) as JsonTokenType == JSON_TOKEN_STRING {
                        ctx = JSON_PARSE_OBJECT_NEXT;
                    } else {
                        ctx = JSON_PARSE_ARRAY_NEXT;
                    }
                }
                JSON_TOKEN_COLON => {
                    ctx = JSON_PARSE_OBJECT_LABEL;
                }
                JSON_TOKEN_END => {
                    ctx = JSON_PARSE_END;
                }
                NT_MORE_ARRAY_ELEMENTS => {
                    ctx = JSON_PARSE_ARRAY_NEXT;
                }
                NT_ARRAY_ELEMENTS => {
                    ctx = JSON_PARSE_ARRAY_START;
                }
                NT_MORE_KEY_PAIRS => {
                    ctx = JSON_PARSE_OBJECT_NEXT;
                }
                NT_KEY_PAIRS => {
                    ctx = JSON_PARSE_OBJECT_START;
                }
                _ => {
                    ctx = JSON_PARSE_VALUE;
                }
            }
            return report_parse_error(ctx, lex);
        }
    }

    JSON_SUCCESS
}

/*
 *	Recursive Descent parse routines. There is one for each structural
 *	element in a json document:
 *	  - scalar (string, number, true, false, null)
 *	  - array  ( [ ] )
 *	  - array element
 *	  - object ( { } )
 *	  - object field
 */
#[inline(always)]
unsafe fn parse_scalar(lex: *mut JsonLexContext, sem: *const JsonSemAction) -> JsonParseErrorType {
    let mut val: *mut c_char = null_mut();
    let sfunc: json_scalar_action = (*sem).scalar;
    let tok: JsonTokenType = lex_peek(lex);
    let mut result: JsonParseErrorType;

    /* a scalar must be a string, a number, true, false, or null */
    if tok != JSON_TOKEN_STRING
        && tok != JSON_TOKEN_NUMBER
        && tok != JSON_TOKEN_TRUE
        && tok != JSON_TOKEN_FALSE
        && tok != JSON_TOKEN_NULL
    {
        return report_parse_error(JSON_PARSE_VALUE, lex);
    }

    /* if no semantic function, just consume the token */
    if sfunc.is_none() {
        return json_lex(lex);
    }

    /* extract the de-escaped string value, or the raw lexeme */
    if lex_peek(lex) == JSON_TOKEN_STRING {
        if (*lex).need_escapes {
            val = STRDUP((*(*lex).strval).data);
            if val.is_null() {
                return JSON_OUT_OF_MEMORY;
            }
        }
    } else {
        let len: c_int = (*lex).token_terminator.offset_from((*lex).token_start) as c_int;

        val = ALLOC(len.wrapping_add(1) as Size).cast::<c_char>();
        if val.is_null() {
            return JSON_OUT_OF_MEMORY;
        }

        memcpy(
            val.cast::<c_void>(),
            (*lex).token_start.cast::<c_void>(),
            len as usize,
        );
        *val.offset(len as isize) = b'\0' as c_char;
    }

    /* consume the token */
    result = json_lex(lex);
    if result != JSON_SUCCESS {
        FREE(val);
        return result;
    }

    /*
     * invoke the callback, which may take ownership of val. For string
     * values, val is NULL if need_escapes is false.
     */
    result = sfunc.unwrap_unchecked()((*sem).semstate, val, tok);

    if (*lex).flags & JSONLEX_CTX_OWNS_TOKENS as uint32 != 0 {
        FREE(val);
    }

    result
}

unsafe fn parse_object_field(
    lex: *mut JsonLexContext,
    sem: *const JsonSemAction,
) -> JsonParseErrorType {
    /*
     * An object field is "fieldname" : value where value can be a scalar,
     * object or array.  Note: in user-facing docs and error messages, we
     * generally call a field name a "key".
     */

    let mut fname: *mut c_char = null_mut();
    let ostart: json_ofield_action = (*sem).object_field_start;
    let oend: json_ofield_action = (*sem).object_field_end;
    let isnull: bool;
    let tok: JsonTokenType;
    let mut result: JsonParseErrorType;

    if lex_peek(lex) != JSON_TOKEN_STRING {
        return report_parse_error(JSON_PARSE_STRING, lex);
    }
    if (ostart.is_some() || oend.is_some()) && (*lex).need_escapes {
        /* fname is NULL if need_escapes is false */
        fname = STRDUP((*(*lex).strval).data);
        if fname.is_null() {
            return JSON_OUT_OF_MEMORY;
        }
    }
    result = json_lex(lex);
    if result != JSON_SUCCESS {
        FREE(fname);
        return result;
    }

    result = lex_expect(JSON_PARSE_OBJECT_LABEL, lex, JSON_TOKEN_COLON);
    if result != JSON_SUCCESS {
        FREE(fname);
        return result;
    }

    tok = lex_peek(lex);
    isnull = tok == JSON_TOKEN_NULL;

    'ofield_cleanup: {
        if ostart.is_some() {
            result = ostart.unwrap_unchecked()((*sem).semstate, fname, isnull);
            if result != JSON_SUCCESS {
                break 'ofield_cleanup;
            }
        }

        result = match tok {
            JSON_TOKEN_OBJECT_START => parse_object(lex, sem),
            JSON_TOKEN_ARRAY_START => parse_array(lex, sem),
            _ => parse_scalar(lex, sem),
        };
        if result != JSON_SUCCESS {
            break 'ofield_cleanup;
        }

        if oend.is_some() {
            result = oend.unwrap_unchecked()((*sem).semstate, fname, isnull);
            if result != JSON_SUCCESS {
                break 'ofield_cleanup;
            }
        }
    }

    /* ofield_cleanup: */
    if (*lex).flags & JSONLEX_CTX_OWNS_TOKENS as uint32 != 0 {
        FREE(fname);
    }
    result
}

unsafe fn parse_object(lex: *mut JsonLexContext, sem: *const JsonSemAction) -> JsonParseErrorType {
    /*
     * an object is a possibly empty sequence of object fields, separated by
     * commas and surrounded by curly braces.
     */
    let ostart: json_struct_action = (*sem).object_start;
    let oend: json_struct_action = (*sem).object_end;
    let tok: JsonTokenType;
    let mut result: JsonParseErrorType;

    /*
     * TODO: clients need some way to put a bound on stack growth. Parse level
     * limits maybe?
     */
    check_stack_depth();

    if ostart.is_some() {
        result = ostart.unwrap_unchecked()((*sem).semstate);
        if result != JSON_SUCCESS {
            return result;
        }
    }

    /*
     * Data inside an object is at a higher nesting level than the object
     * itself. Note that we increment this after we call the semantic routine
     * for the object start and restore it before we call the routine for the
     * object end.
     */
    (*lex).lex_level += 1;

    Assert!(lex_peek(lex) == JSON_TOKEN_OBJECT_START);
    result = json_lex(lex);
    if result != JSON_SUCCESS {
        return result;
    }

    tok = lex_peek(lex);
    match tok {
        JSON_TOKEN_STRING => {
            result = parse_object_field(lex, sem);
            while result == JSON_SUCCESS && lex_peek(lex) == JSON_TOKEN_COMMA {
                result = json_lex(lex);
                if result != JSON_SUCCESS {
                    break;
                }
                result = parse_object_field(lex, sem);
            }
        }
        JSON_TOKEN_OBJECT_END => {}
        _ => {
            /* case of an invalid initial token inside the object */
            result = report_parse_error(JSON_PARSE_OBJECT_START, lex);
        }
    }
    if result != JSON_SUCCESS {
        return result;
    }

    result = lex_expect(JSON_PARSE_OBJECT_NEXT, lex, JSON_TOKEN_OBJECT_END);
    if result != JSON_SUCCESS {
        return result;
    }

    (*lex).lex_level -= 1;

    if oend.is_some() {
        result = oend.unwrap_unchecked()((*sem).semstate);
        if result != JSON_SUCCESS {
            return result;
        }
    }

    JSON_SUCCESS
}

unsafe fn parse_array_element(
    lex: *mut JsonLexContext,
    sem: *const JsonSemAction,
) -> JsonParseErrorType {
    let astart: json_aelem_action = (*sem).array_element_start;
    let aend: json_aelem_action = (*sem).array_element_end;
    let tok: JsonTokenType = lex_peek(lex);
    let mut result: JsonParseErrorType;
    let isnull: bool;

    isnull = tok == JSON_TOKEN_NULL;

    if astart.is_some() {
        result = astart.unwrap_unchecked()((*sem).semstate, isnull);
        if result != JSON_SUCCESS {
            return result;
        }
    }

    /* an array element is any object, array or scalar */
    result = match tok {
        JSON_TOKEN_OBJECT_START => parse_object(lex, sem),
        JSON_TOKEN_ARRAY_START => parse_array(lex, sem),
        _ => parse_scalar(lex, sem),
    };

    if result != JSON_SUCCESS {
        return result;
    }

    if aend.is_some() {
        result = aend.unwrap_unchecked()((*sem).semstate, isnull);
        if result != JSON_SUCCESS {
            return result;
        }
    }

    JSON_SUCCESS
}

unsafe fn parse_array(lex: *mut JsonLexContext, sem: *const JsonSemAction) -> JsonParseErrorType {
    /*
     * an array is a possibly empty sequence of array elements, separated by
     * commas and surrounded by square brackets.
     */
    let astart: json_struct_action = (*sem).array_start;
    let aend: json_struct_action = (*sem).array_end;
    let mut result: JsonParseErrorType;

    check_stack_depth();

    if astart.is_some() {
        result = astart.unwrap_unchecked()((*sem).semstate);
        if result != JSON_SUCCESS {
            return result;
        }
    }

    /*
     * Data inside an array is at a higher nesting level than the array
     * itself. Note that we increment this after we call the semantic routine
     * for the array start and restore it before we call the routine for the
     * array end.
     */
    (*lex).lex_level += 1;

    result = lex_expect(JSON_PARSE_ARRAY_START, lex, JSON_TOKEN_ARRAY_START);
    if result == JSON_SUCCESS && lex_peek(lex) != JSON_TOKEN_ARRAY_END {
        result = parse_array_element(lex, sem);

        while result == JSON_SUCCESS && lex_peek(lex) == JSON_TOKEN_COMMA {
            result = json_lex(lex);
            if result != JSON_SUCCESS {
                break;
            }
            result = parse_array_element(lex, sem);
        }
    }
    if result != JSON_SUCCESS {
        return result;
    }

    result = lex_expect(JSON_PARSE_ARRAY_NEXT, lex, JSON_TOKEN_ARRAY_END);
    if result != JSON_SUCCESS {
        return result;
    }

    (*lex).lex_level -= 1;

    if aend.is_some() {
        result = aend.unwrap_unchecked()((*sem).semstate);
        if result != JSON_SUCCESS {
            return result;
        }
    }

    JSON_SUCCESS
}

/*
 * Lex one token from the input stream.
 *
 * When doing incremental parsing, we can reach the end of the input string
 * without having (or knowing we have) a complete token. If it's not the
 * final chunk of input, the partial token is then saved to the lex
 * structure's ptok StringInfo. On subsequent calls input is appended to this
 * buffer until we have something that we think is a complete token,
 * which is then lexed using a recursive call to json_lex. Processing then
 * continues as normal on subsequent calls.
 *
 * Note than when doing incremental processing, the lex.prev_token_terminator
 * should not be relied on. It could point into a previous input chunk or
 * worse.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_lex(lex: *mut JsonLexContext) -> JsonParseErrorType {
    let mut s: *const c_char;
    let end: *const c_char = (*lex).input.add((*lex).input_length);
    let result: JsonParseErrorType;

    if lex == &raw mut failed_oom || (*lex).inc_state == (&raw mut failed_inc_oom).cast() {
        return JSON_OUT_OF_MEMORY;
    }

    if (*lex).incremental {
        if (*inc_state_of(lex)).partial_completed {
            /*
             * We just lexed a completed partial token on the last call, so
             * reset everything
             */
            jsonapi_resetStringInfo(&raw mut (*inc_state_of(lex)).partial_token);
            (*lex).token_terminator = (*lex).input;
            (*inc_state_of(lex)).partial_completed = false;
        }

        // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
    }

    s = (*lex).token_terminator;

    if (*lex).incremental && (*inc_state_of(lex)).partial_token.len != 0 {
        /*
         * We have a partial token. Extend it and if completed lex it by a
         * recursive call
         */
        let ptok: StringInfo = &raw mut (*inc_state_of(lex)).partial_token;
        let mut added: usize = 0;
        let mut tok_done: bool = false;
        let mut dummy_lex: JsonLexContext = core::mem::zeroed();
        let partial_result: JsonParseErrorType;

        if *(*ptok).data.add(0) == b'"' as c_char {
            /*
             * It's a string. Accumulate characters until we reach an
             * unescaped '"'.
             */
            let mut escapes: c_int = 0;

            let mut i: c_int = (*ptok).len - 1;
            while i > 0 {
                /* count the trailing backslashes on the partial token */
                if *(*ptok).data.offset(i as isize) == b'\\' as c_char {
                    escapes = escapes.wrapping_add(1);
                } else {
                    break;
                }
                i -= 1;
            }

            let mut i: usize = 0;
            while i < (*lex).input_length {
                let c: c_char = *(*lex).input.add(i);

                jsonapi_appendStringInfoCharMacro(ptok, c);
                added += 1;
                if c == b'"' as c_char && escapes % 2 == 0 {
                    tok_done = true;
                    break;
                }
                if c == b'\\' as c_char {
                    escapes = escapes.wrapping_add(1);
                } else {
                    escapes = 0;
                }
                i += 1;
            }
        } else {
            /* not a string */
            let c: c_char = *(*ptok).data.add(0);

            if c == b'-' as c_char || (c >= b'0' as c_char && c <= b'9' as c_char) {
                /*
                 * Accumulate numeric continuations, respecting JSON number
                 * grammar: -? int [frac] [exp]
                 *
                 * We must track what parts of the number we've already seen
                 * so we don't over-consume.  '.' is valid only once and not
                 * after 'e'/'E'; 'e'/'E' is valid only once; '+'/'-' are
                 * valid only immediately after 'e'/'E'.
                 */
                let mut numend: bool = false;
                let mut seen_dot: bool = false;
                let mut seen_exp: bool = false;
                let mut prev: c_char;

                /* Scan existing partial token for state */
                let mut j: c_int = 0;
                while j < (*ptok).len {
                    let pc: c_char = *(*ptok).data.offset(j as isize);

                    if pc == b'.' as c_char {
                        seen_dot = true;
                    } else if pc == b'e' as c_char || pc == b'E' as c_char {
                        seen_exp = true;
                    }
                    j += 1;
                }
                prev = *(*ptok).data.offset(((*ptok).len - 1) as isize);

                let mut i: usize = 0;
                while i < (*lex).input_length && !numend {
                    let cc: c_char = *(*lex).input.add(i);

                    /* (switch (cc): every label is an ASCII character) */
                    match cc as c_uchar {
                        b'+' | b'-' => {
                            if prev != b'e' as c_char && prev != b'E' as c_char {
                                numend = true;
                            } else {
                                jsonapi_appendStringInfoCharMacro(ptok, cc);
                                added += 1;
                            }
                        }
                        b'.' => {
                            if seen_dot || seen_exp {
                                numend = true;
                            } else {
                                seen_dot = true;
                                jsonapi_appendStringInfoCharMacro(ptok, cc);
                                added += 1;
                            }
                        }
                        b'e' | b'E' => {
                            if seen_exp {
                                numend = true;
                            } else {
                                seen_exp = true;
                                jsonapi_appendStringInfoCharMacro(ptok, cc);
                                added += 1;
                            }
                        }
                        b'0' | b'1' | b'2' | b'3' | b'4' | b'5' | b'6' | b'7' | b'8' | b'9' => {
                            jsonapi_appendStringInfoCharMacro(ptok, cc);
                            added += 1;
                        }
                        _ => {
                            numend = true;
                        }
                    }
                    if !numend {
                        prev = cc;
                    }
                    i += 1;
                }
            }

            /*
             * Add any remaining alphanumeric chars. This takes care of the
             * {null, false, true} literals as well as any trailing
             * alphanumeric junk on non-string tokens.
             */
            let mut i: usize = added;
            while i < (*lex).input_length {
                let cc: c_char = *(*lex).input.add(i);

                if JSON_ALPHANUMERIC_CHAR(cc) {
                    jsonapi_appendStringInfoCharMacro(ptok, cc);
                    added += 1;
                } else {
                    tok_done = true;
                    break;
                }
                i += 1;
            }
            if added == (*lex).input_length && (*inc_state_of(lex)).is_last_chunk {
                tok_done = true;
            }
        }

        if !tok_done {
            /* We should have consumed the whole chunk in this case. */
            Assert!(added == (*lex).input_length);

            if !(*inc_state_of(lex)).is_last_chunk {
                return JSON_INCOMPLETE;
            }

            /* json_errdetail() needs access to the accumulated token. */
            (*lex).token_start = (*ptok).data;
            (*lex).token_terminator = (*ptok).data.offset((*ptok).len as isize);
            return JSON_INVALID_TOKEN;
        }

        /*
         * Everything up to lex->input[added] has been added to the partial
         * token, so move the input past it.
         */
        (*lex).input = (*lex).input.add(added);
        (*lex).input_length -= added;

        /* dummy_lex.input = dummy_lex.token_terminator = dummy_lex.line_start = ptok->data; */
        dummy_lex.line_start = (*ptok).data;
        dummy_lex.token_terminator = (*ptok).data;
        dummy_lex.input = (*ptok).data;
        dummy_lex.line_number = (*lex).line_number;
        dummy_lex.input_length = (*ptok).len as usize;
        dummy_lex.input_encoding = (*lex).input_encoding;
        dummy_lex.incremental = false;
        dummy_lex.need_escapes = (*lex).need_escapes;
        dummy_lex.strval = (*lex).strval;

        partial_result = json_lex(&raw mut dummy_lex);

        /*
         * We either have a complete token or an error. In either case we need
         * to point to the partial token data for the semantic or error
         * routines. If it's not an error we'll readjust on the next call to
         * json_lex.
         */
        (*lex).token_type = dummy_lex.token_type;
        (*lex).line_number = dummy_lex.line_number;

        /*
         * We know the prev_token_terminator must be back in some previous
         * piece of input, so we just make it NULL.
         */
        (*lex).prev_token_terminator = core::ptr::null();

        /*
         * Normally token_start would be ptok->data, but it could be later,
         * see json_lex_string's handling of invalid escapes.
         */
        (*lex).token_start = dummy_lex.token_start;
        (*lex).token_terminator = dummy_lex.token_terminator;
        if partial_result == JSON_SUCCESS {
            /* make sure we've used all the input */
            if (*lex).token_terminator.offset_from((*lex).token_start) != (*ptok).len as isize {
                Assert!(false);
                return JSON_INVALID_TOKEN;
            }

            (*inc_state_of(lex)).partial_completed = true;
        }
        return partial_result;
        /* end of partial token processing */
    }

    /* Skip leading whitespace. */
    while s < end
        && (*s == b' ' as c_char
            || *s == b'\t' as c_char
            || *s == b'\n' as c_char
            || *s == b'\r' as c_char)
    {
        /* if (*s++ == '\n') */
        let c: c_char = *s;

        s = s.add(1);
        if c == b'\n' as c_char {
            (*lex).line_number = (*lex).line_number.wrapping_add(1);
            (*lex).line_start = s;
        }
    }
    (*lex).token_start = s;

    /* Determine token type. */
    if s >= end {
        (*lex).token_start = core::ptr::null();
        (*lex).prev_token_terminator = (*lex).token_terminator;
        (*lex).token_terminator = s;
        (*lex).token_type = JSON_TOKEN_END;
    } else {
        /* (switch (*s): every label is an ASCII character) */
        match *s as c_uchar {
            /* Single-character token, some kind of punctuation mark. */
            b'{' => {
                (*lex).prev_token_terminator = (*lex).token_terminator;
                (*lex).token_terminator = s.add(1);
                (*lex).token_type = JSON_TOKEN_OBJECT_START;
            }
            b'}' => {
                (*lex).prev_token_terminator = (*lex).token_terminator;
                (*lex).token_terminator = s.add(1);
                (*lex).token_type = JSON_TOKEN_OBJECT_END;
            }
            b'[' => {
                (*lex).prev_token_terminator = (*lex).token_terminator;
                (*lex).token_terminator = s.add(1);
                (*lex).token_type = JSON_TOKEN_ARRAY_START;
            }
            b']' => {
                (*lex).prev_token_terminator = (*lex).token_terminator;
                (*lex).token_terminator = s.add(1);
                (*lex).token_type = JSON_TOKEN_ARRAY_END;
            }
            b',' => {
                (*lex).prev_token_terminator = (*lex).token_terminator;
                (*lex).token_terminator = s.add(1);
                (*lex).token_type = JSON_TOKEN_COMMA;
            }
            b':' => {
                (*lex).prev_token_terminator = (*lex).token_terminator;
                (*lex).token_terminator = s.add(1);
                (*lex).token_type = JSON_TOKEN_COLON;
            }
            b'"' => {
                /* string */
                result = json_lex_string(lex);
                if result != JSON_SUCCESS {
                    return result;
                }
                (*lex).token_type = JSON_TOKEN_STRING;
            }
            b'-' => {
                /* Negative number. */
                result = json_lex_number(lex, s.add(1), null_mut(), null_mut());
                if result != JSON_SUCCESS {
                    return result;
                }
                (*lex).token_type = JSON_TOKEN_NUMBER;
            }
            b'0' | b'1' | b'2' | b'3' | b'4' | b'5' | b'6' | b'7' | b'8' | b'9' => {
                /* Positive number. */
                result = json_lex_number(lex, s, null_mut(), null_mut());
                if result != JSON_SUCCESS {
                    return result;
                }
                (*lex).token_type = JSON_TOKEN_NUMBER;
            }
            _ => {
                let mut p: *const c_char;

                /*
                 * We're not dealing with a string, number, legal
                 * punctuation mark, or end of string.  The only legal
                 * tokens we might find here are true, false, and null,
                 * but for error reporting purposes we scan until we see a
                 * non-alphanumeric character.  That way, we can report
                 * the whole word as an unexpected token, rather than just
                 * some unintuitive prefix thereof.
                 */
                p = s;
                while p < end && JSON_ALPHANUMERIC_CHAR(*p) {
                    /* skip */
                    p = p.add(1);
                }

                /*
                 * We got some sort of unexpected punctuation or an
                 * otherwise unexpected character, so just complain about
                 * that one character.
                 */
                if p == s {
                    (*lex).prev_token_terminator = (*lex).token_terminator;
                    (*lex).token_terminator = s.add(1);
                    return JSON_INVALID_TOKEN;
                }

                if (*lex).incremental
                    && !(*inc_state_of(lex)).is_last_chunk
                    && p == (*lex).input.add((*lex).input_length)
                {
                    jsonapi_appendBinaryStringInfo(
                        &raw mut (*inc_state_of(lex)).partial_token,
                        s,
                        end.offset_from(s) as c_int,
                    );
                    return JSON_INCOMPLETE;
                }

                /*
                 * We've got a real alphanumeric token here.  If it
                 * happens to be true, false, or null, all is well.  If
                 * not, error out.
                 */
                (*lex).prev_token_terminator = (*lex).token_terminator;
                (*lex).token_terminator = p;
                if p.offset_from(s) == 4 {
                    if memcmp(s.cast::<c_void>(), c"true".as_ptr().cast::<c_void>(), 4) == 0 {
                        (*lex).token_type = JSON_TOKEN_TRUE;
                    } else if memcmp(s.cast::<c_void>(), c"null".as_ptr().cast::<c_void>(), 4) == 0
                    {
                        (*lex).token_type = JSON_TOKEN_NULL;
                    } else {
                        return JSON_INVALID_TOKEN;
                    }
                } else if p.offset_from(s) == 5
                    && memcmp(s.cast::<c_void>(), c"false".as_ptr().cast::<c_void>(), 5) == 0
                {
                    (*lex).token_type = JSON_TOKEN_FALSE;
                } else {
                    return JSON_INVALID_TOKEN;
                }
            }
        } /* end of switch */
    }

    if (*lex).incremental
        && (*lex).token_type == JSON_TOKEN_END
        && !(*inc_state_of(lex)).is_last_chunk
    {
        JSON_INCOMPLETE
    } else {
        JSON_SUCCESS
    }
}

/*
 * The next token in the input stream is known to be a string; lex it.
 *
 * If lex->strval isn't NULL, fill it with the decoded string.
 * Set lex->token_terminator to the end of the decoded input, and in
 * success cases, transfer its previous value to lex->prev_token_terminator.
 * Return JSON_SUCCESS or an error code.
 *
 * Note: be careful that all error exits advance lex->token_terminator
 * to the point after the character we detected the error on.
 */
#[inline(always)]
unsafe fn json_lex_string(lex: *mut JsonLexContext) -> JsonParseErrorType {
    let mut s: *const c_char;
    let end: *const c_char = (*lex).input.add((*lex).input_length);
    let mut hi_surrogate: c_int = -1;

    /* Convenience macros for error exits */
    macro_rules! FAIL_OR_INCOMPLETE_AT_CHAR_START {
        ($code:expr) => {{
            if (*lex).incremental && !(*inc_state_of(lex)).is_last_chunk {
                jsonapi_appendBinaryStringInfo(
                    &raw mut (*inc_state_of(lex)).partial_token,
                    (*lex).token_start,
                    end.offset_from((*lex).token_start) as c_int,
                );
                return JSON_INCOMPLETE;
            }
            (*lex).token_terminator = s;
            return $code;
        }};
    }
    macro_rules! FAIL_AT_CHAR_END {
        ($code:expr) => {{
            let remaining: isize /* ptrdiff_t */ = end.offset_from(s);
            let charlen: c_int;
            charlen =
                pg_encoding_mblen_or_incomplete((*lex).input_encoding, s, remaining as usize);
            (*lex).token_terminator = if charlen as isize <= remaining {
                s.offset(charlen as isize)
            } else {
                end
            };
            return $code;
        }};
    }

    if (*lex).need_escapes {
        // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
        jsonapi_resetStringInfo((*lex).strval);
    }

    Assert!((*lex).input_length > 0);
    s = (*lex).token_start;
    loop {
        s = s.add(1);
        /* Premature end of the string. */
        if s >= end {
            FAIL_OR_INCOMPLETE_AT_CHAR_START!(JSON_INVALID_TOKEN);
        } else if *s == b'"' as c_char {
            break;
        } else if *s == b'\\' as c_char {
            /* OK, we have an escape character. */
            s = s.add(1);
            if s >= end {
                FAIL_OR_INCOMPLETE_AT_CHAR_START!(JSON_INVALID_TOKEN);
            } else if *s == b'u' as c_char {
                let mut i: c_int;
                let mut ch: c_int = 0;

                i = 1;
                while i <= 4 {
                    s = s.add(1);
                    if s >= end {
                        FAIL_OR_INCOMPLETE_AT_CHAR_START!(JSON_INVALID_TOKEN);
                    } else if *s >= b'0' as c_char && *s <= b'9' as c_char {
                        ch = (ch * 16) + (*s as c_int - b'0' as c_int);
                    } else if *s >= b'a' as c_char && *s <= b'f' as c_char {
                        ch = (ch * 16) + (*s as c_int - b'a' as c_int) + 10;
                    } else if *s >= b'A' as c_char && *s <= b'F' as c_char {
                        ch = (ch * 16) + (*s as c_int - b'A' as c_int) + 10;
                    } else {
                        FAIL_AT_CHAR_END!(JSON_UNICODE_ESCAPE_FORMAT);
                    }
                    i += 1;
                }
                if (*lex).need_escapes {
                    /*
                     * Combine surrogate pairs.
                     */
                    if is_utf16_surrogate_first(ch as char32_t) {
                        if hi_surrogate != -1 {
                            FAIL_AT_CHAR_END!(JSON_UNICODE_HIGH_SURROGATE);
                        }
                        hi_surrogate = ch;
                        continue;
                    } else if is_utf16_surrogate_second(ch as char32_t) {
                        if hi_surrogate == -1 {
                            FAIL_AT_CHAR_END!(JSON_UNICODE_LOW_SURROGATE);
                        }
                        ch = surrogate_pair_to_codepoint(hi_surrogate as char16_t, ch as char16_t)
                            as c_int;
                        hi_surrogate = -1;
                    }

                    if hi_surrogate != -1 {
                        FAIL_AT_CHAR_END!(JSON_UNICODE_LOW_SURROGATE);
                    }

                    /*
                     * Reject invalid cases.  We can't have a value above
                     * 0xFFFF here (since we only accepted 4 hex digits
                     * above), so no need to test for out-of-range chars.
                     */
                    if ch == 0 {
                        /* We can't allow this, since our TEXT type doesn't */
                        FAIL_AT_CHAR_END!(JSON_UNICODE_CODE_POINT_ZERO);
                    }

                    /*
                     * Add the represented character to lex->strval.  In the
                     * backend, we can let pg_unicode_to_server_noerror()
                     * handle any required character set conversion; in
                     * frontend, we can only deal with trivial conversions.
                     */
                    {
                        let mut cbuf: [c_char; MAX_UNICODE_EQUIVALENT_STRING as usize + 1] =
                            [0; MAX_UNICODE_EQUIVALENT_STRING as usize + 1]; /* uninitialized in the C */

                        if !pg_unicode_to_server_noerror(
                            ch as char32_t,
                            cbuf.as_mut_ptr().cast::<c_uchar>(),
                        ) {
                            FAIL_AT_CHAR_END!(JSON_UNICODE_UNTRANSLATABLE);
                        }
                        appendStringInfoString((*lex).strval, cbuf.as_ptr());
                    }
                    // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
                }
            } else if (*lex).need_escapes {
                if hi_surrogate != -1 {
                    FAIL_AT_CHAR_END!(JSON_UNICODE_LOW_SURROGATE);
                }

                /* (switch (*s): every label is an ASCII character) */
                match *s as c_uchar {
                    b'"' | b'\\' | b'/' => {
                        jsonapi_appendStringInfoChar((*lex).strval, *s);
                    }
                    b'b' => {
                        jsonapi_appendStringInfoChar((*lex).strval, b'\x08' as c_char);
                    }
                    b'f' => {
                        jsonapi_appendStringInfoChar((*lex).strval, b'\x0c' as c_char);
                    }
                    b'n' => {
                        jsonapi_appendStringInfoChar((*lex).strval, b'\n' as c_char);
                    }
                    b'r' => {
                        jsonapi_appendStringInfoChar((*lex).strval, b'\r' as c_char);
                    }
                    b't' => {
                        jsonapi_appendStringInfoChar((*lex).strval, b'\t' as c_char);
                    }
                    _ => {
                        /*
                         * Not a valid string escape, so signal error.  We
                         * adjust token_start so that just the escape sequence
                         * is reported, not the whole string.
                         */
                        (*lex).token_start = s;
                        FAIL_AT_CHAR_END!(JSON_ESCAPING_INVALID);
                    }
                }
            } else if strchr(c"\"\\/bfnrt".as_ptr(), *s as c_int).is_null() {
                /*
                 * Simpler processing if we're not bothered about de-escaping
                 *
                 * It's very tempting to remove the strchr() call here and
                 * replace it with a switch statement, but testing so far has
                 * shown it's not a performance win.
                 */
                (*lex).token_start = s;
                FAIL_AT_CHAR_END!(JSON_ESCAPING_INVALID);
            }
        } else {
            let mut p: *const c_char = s;

            if hi_surrogate != -1 {
                FAIL_AT_CHAR_END!(JSON_UNICODE_LOW_SURROGATE);
            }

            /*
             * Skip to the first byte that requires special handling, so we
             * can batch calls to jsonapi_appendBinaryStringInfo.
             */
            /* (end - sizeof(Vector8) may point before the input, as in the C) */
            /*
             * PERF: 19.0 calls pg_lfind8 twice and pg_lfind8_le once per
             * chunk, each loading the same sizeof(Vector8) bytes and stopping
             * at the first hit.  Load the chunk once and test all three; the
             * loop stops at the same chunk, so p ends at the same place.
             */
            while p < end.wrapping_sub(size_of::<Vector8>()) {
                let mut chunk: Vector8 = core::mem::zeroed();

                vector8_load(&raw mut chunk, p.cast::<uint8>());
                if vector8_has(chunk, b'\\') | vector8_has(chunk, b'"') | vector8_has_le(chunk, 31)
                {
                    break;
                }
                p = p.add(size_of::<Vector8>());
            }

            while p < end {
                if *p == b'\\' as c_char || *p == b'"' as c_char {
                    break;
                } else if *p as c_uchar <= 31 {
                    /* Per RFC4627, these characters MUST be escaped. */
                    /*
                     * Since *p isn't printable, exclude it from the context
                     * string
                     */
                    (*lex).token_terminator = p;
                    return JSON_ESCAPING_REQUIRED;
                }
                p = p.add(1);
            }

            if (*lex).need_escapes {
                jsonapi_appendBinaryStringInfo((*lex).strval, s, p.offset_from(s) as c_int);
            }

            /*
             * s will be incremented at the top of the loop, so set it to just
             * behind our lookahead position
             */
            s = p.sub(1);
        }
    }

    if hi_surrogate != -1 {
        (*lex).token_terminator = s.add(1);
        return JSON_UNICODE_LOW_SURROGATE;
    }

    // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

    /* Hooray, we found the end of the string! */
    (*lex).prev_token_terminator = (*lex).token_terminator;
    (*lex).token_terminator = s.add(1);
    JSON_SUCCESS
}

/*
 * The next token in the input stream is known to be a number; lex it.
 *
 * In JSON, a number consists of four parts:
 *
 * (1) An optional minus sign ('-').
 *
 * (2) Either a single '0', or a string of one or more digits that does not
 *	   begin with a '0'.
 *
 * (3) An optional decimal part, consisting of a period ('.') followed by
 *	   one or more digits.  (Note: While this part can be omitted
 *	   completely, it's not OK to have only the decimal point without
 *	   any digits afterwards.)
 *
 * (4) An optional exponent part, consisting of 'e' or 'E', optionally
 *	   followed by '+' or '-', followed by one or more digits.  (Note:
 *	   As with the decimal part, if 'e' or 'E' is present, it must be
 *	   followed by at least one digit.)
 *
 * The 's' argument to this function points to the ostensible beginning
 * of part 2 - i.e. the character after any optional minus sign, or the
 * first character of the string if there is none.
 *
 * If num_err is not NULL, we return an error flag to *num_err rather than
 * raising an error for a badly-formed number.  Also, if total_len is not NULL
 * the distance from lex->input to the token end+1 is returned to *total_len.
 */
/*
 * len is an int, as in the C; each comparison with the usize
 * input_length converts it to usize, and its increments wrap as the C's
 * do under -fwrapv.
 */
#[inline(always)]
unsafe fn json_lex_number(
    lex: *mut JsonLexContext,
    mut s: *const c_char,
    num_err: *mut bool,
    total_len: *mut usize,
) -> JsonParseErrorType {
    let mut error: bool = false;
    let mut len: c_int = s.offset_from((*lex).input) as c_int;

    /* Part (1): leading sign indicator. */
    /* Caller already did this for us; so do nothing. */

    /* Part (2): parse main digit string. */
    if (len as usize) < (*lex).input_length && *s == b'0' as c_char {
        s = s.add(1);
        len = len.wrapping_add(1);
    } else if (len as usize) < (*lex).input_length && *s >= b'1' as c_char && *s <= b'9' as c_char {
        loop {
            s = s.add(1);
            len = len.wrapping_add(1);
            if !((len as usize) < (*lex).input_length
                && *s >= b'0' as c_char
                && *s <= b'9' as c_char)
            {
                break;
            }
        }
    } else {
        error = true;
    }

    /* Part (3): parse optional decimal portion. */
    if (len as usize) < (*lex).input_length && *s == b'.' as c_char {
        s = s.add(1);
        len = len.wrapping_add(1);
        if len as usize == (*lex).input_length || *s < b'0' as c_char || *s > b'9' as c_char {
            error = true;
        } else {
            loop {
                s = s.add(1);
                len = len.wrapping_add(1);
                if !((len as usize) < (*lex).input_length
                    && *s >= b'0' as c_char
                    && *s <= b'9' as c_char)
                {
                    break;
                }
            }
        }
    }

    /* Part (4): parse optional exponent. */
    if (len as usize) < (*lex).input_length && (*s == b'e' as c_char || *s == b'E' as c_char) {
        s = s.add(1);
        len = len.wrapping_add(1);
        if (len as usize) < (*lex).input_length && (*s == b'+' as c_char || *s == b'-' as c_char) {
            s = s.add(1);
            len = len.wrapping_add(1);
        }
        if len as usize == (*lex).input_length || *s < b'0' as c_char || *s > b'9' as c_char {
            error = true;
        } else {
            loop {
                s = s.add(1);
                len = len.wrapping_add(1);
                if !((len as usize) < (*lex).input_length
                    && *s >= b'0' as c_char
                    && *s <= b'9' as c_char)
                {
                    break;
                }
            }
        }
    }

    /*
     * Check for trailing garbage.  As in json_lex(), any alphanumeric stuff
     * here should be considered part of the token for error-reporting
     * purposes.
     */
    while (len as usize) < (*lex).input_length && JSON_ALPHANUMERIC_CHAR(*s) {
        error = true;
        s = s.add(1);
        len = len.wrapping_add(1);
    }

    if !total_len.is_null() {
        *total_len = len as usize;
    }

    if (*lex).incremental
        && !(*inc_state_of(lex)).is_last_chunk
        && len as usize >= (*lex).input_length
    {
        jsonapi_appendBinaryStringInfo(
            &raw mut (*inc_state_of(lex)).partial_token,
            (*lex).token_start,
            s.offset_from((*lex).token_start) as c_int,
        );
        if !num_err.is_null() {
            *num_err = error;
        }

        return JSON_INCOMPLETE;
    } else if !num_err.is_null() {
        /* let the caller handle any error */
        *num_err = error;
    } else {
        /* return token endpoint */
        (*lex).prev_token_terminator = (*lex).token_terminator;
        (*lex).token_terminator = s;
        /* handle error if any */
        if error {
            return JSON_INVALID_TOKEN;
        }
    }

    JSON_SUCCESS
}

/*
 * Report a parse error.
 *
 * lex->token_start and lex->token_terminator must identify the current token.
 */
unsafe fn report_parse_error(
    ctx: JsonParseContext,
    lex: *mut JsonLexContext,
) -> JsonParseErrorType {
    /* Handle case where the input ended prematurely. */
    if (*lex).token_start.is_null() || (*lex).token_type == JSON_TOKEN_END {
        return JSON_EXPECTED_MORE;
    }

    /* Otherwise choose the error type based on the parsing context. */
    match ctx {
        JSON_PARSE_END => return JSON_EXPECTED_END,
        JSON_PARSE_VALUE => return JSON_EXPECTED_JSON,
        JSON_PARSE_STRING => return JSON_EXPECTED_STRING,
        JSON_PARSE_ARRAY_START => return JSON_EXPECTED_ARRAY_FIRST,
        JSON_PARSE_ARRAY_NEXT => return JSON_EXPECTED_ARRAY_NEXT,
        JSON_PARSE_OBJECT_START => return JSON_EXPECTED_OBJECT_FIRST,
        JSON_PARSE_OBJECT_LABEL => return JSON_EXPECTED_COLON,
        JSON_PARSE_OBJECT_NEXT => return JSON_EXPECTED_OBJECT_NEXT,
        JSON_PARSE_OBJECT_COMMA => return JSON_EXPECTED_STRING,
        _ => {}
    }

    /*
     * We don't use a default: case, so that the compiler will warn about
     * unhandled enum values.
     */
    Assert!(false);
    JSON_SUCCESS /* silence stupider compilers */
}

/*
 * Construct an (already translated) detail message for a JSON error.
 *
 * The returned pointer should not be freed, the allocation is either static
 * or owned by the JsonLexContext.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_errdetail(
    error: JsonParseErrorType,
    lex: *mut JsonLexContext,
) -> *mut c_char {
    if error == JSON_OUT_OF_MEMORY || lex == &raw mut failed_oom {
        /* Short circuit. Allocating anything for this case is unhelpful. */
        return gettext(c"out of memory".as_ptr());
    }

    if !(*lex).errormsg.is_null() {
        jsonapi_resetStringInfo((*lex).errormsg);
    } else {
        (*lex).errormsg = jsonapi_makeStringInfo();
    }

    /*
     * A helper for error messages that should print the current token. The
     * format must contain exactly one %.*s specifier.
     */
    macro_rules! json_token_error {
        ($lex:expr, $format:tt) => {
            jsonapi_appendStringInfo!(
                (*$lex).errormsg,
                _($format),
                (*$lex).token_terminator.offset_from((*$lex).token_start) as c_int,
                (*$lex).token_start
            )
        };
    }

    match error {
        JSON_INCOMPLETE | JSON_SUCCESS => { /* fall through to the error code after switch */ }
        JSON_INVALID_LEXER_TYPE => {
            if (*lex).incremental {
                return gettext(c"Recursive descent parser cannot use incremental lexer.".as_ptr());
            } else {
                return gettext(c"Incremental parser requires incremental lexer.".as_ptr());
            }
        }
        JSON_NESTING_TOO_DEEP => {
            return gettext(c"JSON nested too deep, maximum permitted depth is 6400.".as_ptr());
        }
        JSON_ESCAPING_INVALID => {
            json_token_error!(lex, "Escape sequence \"\\%.*s\" is invalid.");
        }
        JSON_ESCAPING_REQUIRED => {
            /* (the unsigned char is promoted to int; %x reads it as unsigned) */
            jsonapi_appendStringInfo!(
                (*lex).errormsg,
                _("Character with value 0x%02x must be escaped."),
                *(*lex).token_terminator as c_uchar as c_uint
            );
        }
        JSON_EXPECTED_END => {
            json_token_error!(lex, "Expected end of input, but found \"%.*s\".");
        }
        JSON_EXPECTED_ARRAY_FIRST => {
            json_token_error!(lex, "Expected array element or \"]\", but found \"%.*s\".");
        }
        JSON_EXPECTED_ARRAY_NEXT => {
            json_token_error!(lex, "Expected \",\" or \"]\", but found \"%.*s\".");
        }
        JSON_EXPECTED_COLON => {
            json_token_error!(lex, "Expected \":\", but found \"%.*s\".");
        }
        JSON_EXPECTED_JSON => {
            json_token_error!(lex, "Expected JSON value, but found \"%.*s\".");
        }
        JSON_EXPECTED_MORE => {
            return gettext(c"The input string ended unexpectedly.".as_ptr());
        }
        JSON_EXPECTED_OBJECT_FIRST => {
            json_token_error!(lex, "Expected string or \"}\", but found \"%.*s\".");
        }
        JSON_EXPECTED_OBJECT_NEXT => {
            json_token_error!(lex, "Expected \",\" or \"}\", but found \"%.*s\".");
        }
        JSON_EXPECTED_STRING => {
            json_token_error!(lex, "Expected string, but found \"%.*s\".");
        }
        JSON_INVALID_TOKEN => {
            json_token_error!(lex, "Token \"%.*s\" is invalid.");
        }
        JSON_OUT_OF_MEMORY => { /* should have been handled above; use the error path */ }
        JSON_UNICODE_CODE_POINT_ZERO => {
            return gettext(c"\\u0000 cannot be converted to text.".as_ptr());
        }
        JSON_UNICODE_ESCAPE_FORMAT => {
            return gettext(c"\"\\u\" must be followed by four hexadecimal digits.".as_ptr());
        }
        JSON_UNICODE_HIGH_ESCAPE => {
            /* note: this case is only reachable in frontend not backend */
            return gettext(
                c"Unicode escape values cannot be used for code point values above 007F when the encoding is not UTF8."
                    .as_ptr(),
            );
        }
        JSON_UNICODE_UNTRANSLATABLE => {
            /*
             * Note: this case is only reachable in backend and not frontend.
             * #ifdef it away so the frontend doesn't try to link against
             * backend functionality.
             */
            return psprintf!(
                _("Unicode escape value could not be translated to the server's encoding %s."),
                GetDatabaseEncodingName()
            );
            // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
        }
        JSON_UNICODE_HIGH_SURROGATE => {
            return gettext(c"Unicode high surrogate must not follow a high surrogate.".as_ptr());
        }
        JSON_UNICODE_LOW_SURROGATE => {
            return gettext(c"Unicode low surrogate must follow a high surrogate.".as_ptr());
        }
        JSON_SEM_ACTION_FAILED => { /* fall through to the error code after switch */ }
        _ => { /* (the C's switch has no default: other values go on below) */ }
    }

    /* Note that lex->errormsg can be NULL in shlib code. */
    if !(*lex).errormsg.is_null() && (*(*lex).errormsg).len == 0 {
        /*
         * We don't use a default: case, so that the compiler will warn about
         * unhandled enum values.  But this needs to be here anyway to cover
         * the possibility of an incorrect input.
         */
        jsonapi_appendStringInfo!(
            (*lex).errormsg,
            "unexpected json parse error type: %d",
            error as c_int
        );
    }

    // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

    (*(*lex).errormsg).data
}
