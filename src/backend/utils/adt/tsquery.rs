/*-------------------------------------------------------------------------
 *
 * tsquery.rs
 *	  I/O functions for tsquery
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/tsquery.rs
 *
 * Ported from tsquery.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_long, c_uchar, c_uint, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{ERANGE, errno, isdigit, isspace, memcpy, strchr, strlen, strtol};
use pg_sys::*;

pg_check_decl!(pushOperator(_, _, _));
pg_check_decl!(pushValue(_, _, _, _, _));
pg_check_decl!(pushStop(_));
pg_check_decl!(parse_tsquery(_, _, _, _, _));
pg_check_decl!(tsqueryin(_));
pg_check_decl!(tsqueryout(_));
pg_check_decl!(tsquerysend(_));
pg_check_decl!(tsqueryrecv(_));
pg_check_decl!(tsquerytree(_));

/* FTS operator priorities, see ts_type.h */
#[unsafe(no_mangle)]
pub static tsearch_op_priority: [c_int; OP_COUNT as usize] = [
    4, /* OP_NOT */
    2, /* OP_AND */
    1, /* OP_OR */
    3, /* OP_PHRASE */
];

/*
 * ts_type.h declares `extern PGDLLIMPORT const int
 * tsearch_op_priority[OP_COUNT];`.  The export must have the type bindgen
 * gives that declaration.
 */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const [c_int; OP_COUNT as usize]; 2] = [
            &raw const pg_sys::tsearch_op_priority,
            &raw const tsearch_op_priority,
        ];
    }
};

/*
 * parser's states
 *
 * A C enum whose values are all nonnegative: its type is unsigned int, as
 * the compilers Postgres supports choose.
 */
type ts_parserstate = c_uint;
const WAITOPERAND: ts_parserstate = 1;
const WAITOPERATOR: ts_parserstate = 2;
const WAITFIRSTOPERAND: ts_parserstate = 3;

/*
 * token types for parsing
 */
type ts_tokentype = c_uint;
const PT_END: ts_tokentype = 0;
const PT_ERR: ts_tokentype = 1;
const PT_VAL: ts_tokentype = 2;
const PT_OPR: ts_tokentype = 3;
const PT_OPEN: ts_tokentype = 4;
const PT_CLOSE: ts_tokentype = 5;

/*
 * get token from query string
 *
 * All arguments except "state" are output arguments.
 *
 * If return value is PT_OPR, then *operator is filled with an OP_* code
 * and *weight will contain a distance value in case of phrase operator.
 *
 * If return value is PT_VAL, then *lenval, *strval, *weight, and *prefix
 * are filled.
 *
 * If PT_ERR is returned then a soft error has occurred.  If state->escontext
 * isn't already filled then this should be reported as a generic parse error.
 */
/*
 * The tokenizers are static functions, called only from this file through
 * this pointer, so the pointer has the Rust ABI.
 */
type ts_tokenizer = Option<
    unsafe fn(
        state: TSQueryParserState,
        operator: *mut int8,
        lenval: *mut c_int,
        strval: *mut *mut c_char,
        weight: *mut int16,
        prefix: *mut bool,
    ) -> ts_tokentype,
>;

/*
 * tsearch/ts_utils.h declares this struct without defining it, so the
 * bindings carry it as an opaque pg_sys::TSQueryParserStateData, and
 * TSQueryParserState as a pointer to that.  The definition here is a type of
 * its own, which shadows the opaque one in this file, as does the typedef
 * below.  The exported functions take pg_sys::TSQueryParserState, as their
 * declarations say, and convert the pointer on the way in.
 */
#[repr(C)]
struct TSQueryParserStateData {
    /* Tokenizer used for parsing tsquery */
    gettoken: ts_tokenizer,

    /* State of tokenizer function */
    buffer: *mut c_char, /* entire string we are scanning */
    buf: *mut c_char,    /* current scan point */
    count: c_int,        /* nesting count, incremented by (,
                          * decremented by ) */
    state: ts_parserstate,

    /* polish (prefix) notation in list, filled in by push* functions */
    polstr: *mut List,

    /*
     * Strings from operands are collected in op. curop is a pointer to the
     * end of used space of op.
     */
    op: *mut c_char,
    curop: *mut c_char,
    lenop: c_int,  /* allocated size of op */
    sumlen: c_int, /* used size of op */

    /* state for value's parser */
    valstate: TSVectorParseState,

    /* context object for soft errors - must match valstate's escontext */
    escontext: *mut Node,
}

/* typedef struct TSQueryParserStateData *TSQueryParserState; (ts_utils.h) */
type TSQueryParserState = *mut TSQueryParserStateData;

/*
 * subroutine to parse the modifiers (weight and prefix flag currently)
 * part, like ':AB*' of a query.
 */
unsafe fn get_modifiers(
    mut buf: *mut c_char,
    weight: *mut int16,
    prefix: *mut bool,
) -> *mut c_char {
    *weight = 0;
    *prefix = false;

    if !t_iseq(buf, b':') {
        return buf;
    }

    buf = buf.add(1);
    while *buf != 0 && pg_mblen_cstr(buf) == 1 {
        /*
         * The C switches on the char promoted to int.  Every case label is
         * ASCII, so matching the byte as unsigned char selects the same case
         * whatever the signedness of char.  Each |= is computed in int and
         * stored back into the int16.
         */
        match *buf as c_uchar {
            b'a' | b'A' => {
                *weight = (*weight as c_int | 1 << 3) as int16;
            }
            b'b' | b'B' => {
                *weight = (*weight as c_int | 1 << 2) as int16;
            }
            b'c' | b'C' => {
                *weight = (*weight as c_int | 1 << 1) as int16;
            }
            b'd' | b'D' => {
                *weight = (*weight as c_int | 1) as int16;
            }
            b'*' => {
                *prefix = true;
            }
            _ => {
                return buf;
            }
        }
        buf = buf.add(1);
    }

    buf
}

/*
 * Parse phrase operator. The operator
 * may take the following forms:
 *
 *		a <N> b (distance is exactly N lexemes)
 *		a <-> b (default distance = 1)
 *
 * The buffer should begin with '<' char
 */
unsafe fn parse_phrase_operator(pstate: TSQueryParserState, distance: *mut int16) -> bool {
    pg_func!(parse_phrase_operator);
    /* enum { PHRASE_OPEN = 0, PHRASE_DIST, PHRASE_CLOSE, PHRASE_FINISH } */
    const PHRASE_OPEN: c_uint = 0;
    const PHRASE_DIST: c_uint = 1;
    const PHRASE_CLOSE: c_uint = 2;
    const PHRASE_FINISH: c_uint = 3;
    let mut state: c_uint = PHRASE_OPEN;
    let mut ptr: *mut c_char = (*pstate).buf;
    let mut endptr: *mut c_char = null_mut();
    let mut l: c_long = 1; /* default distance */

    while *ptr != 0 {
        match state {
            PHRASE_OPEN => {
                if t_iseq(ptr, b'<') {
                    state = PHRASE_DIST;
                    ptr = ptr.add(1);
                } else {
                    return false;
                }
            }

            PHRASE_DIST => {
                if t_iseq(ptr, b'-') {
                    state = PHRASE_CLOSE;
                    ptr = ptr.add(1);
                    continue;
                }

                if isdigit(*ptr as c_uchar as c_int) == 0 {
                    return false;
                }

                *errno() = 0;
                l = strtol(ptr, &raw mut endptr, 10);
                if ptr == endptr {
                    return false;
                } else if *errno() == ERANGE || l < 0 || l > MAXENTRYPOS as c_long {
                    ereturn!(
                        (*pstate).escontext,
                        false,
                        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                        errmsg!(
                            "distance in phrase operator must be an integer value between zero and %d inclusive",
                            MAXENTRYPOS
                        )
                    );
                } else {
                    state = PHRASE_CLOSE;
                    ptr = endptr;
                }
            }

            PHRASE_CLOSE => {
                if t_iseq(ptr, b'>') {
                    state = PHRASE_FINISH;
                    ptr = ptr.add(1);
                } else {
                    return false;
                }
            }

            PHRASE_FINISH => {
                *distance = l as int16;
                (*pstate).buf = ptr;
                return true;
            }

            _ => {}
        }
    }

    false
}

/*
 * Parse OR operator used in websearch_to_tsquery(), returns true if we
 * believe that "OR" literal could be an operator OR
 */
unsafe fn parse_or_operator(pstate: TSQueryParserState) -> bool {
    let mut ptr: *mut c_char = (*pstate).buf;

    /* it should begin with "OR" literal */
    if pg_strncasecmp(ptr, c"or".as_ptr(), 2) != 0 {
        return false;
    }

    ptr = ptr.add(2);

    /*
     * it shouldn't be a part of any word but somewhere later it should be
     * some operand
     */
    if *ptr == b'\0' as c_char {
        /* no operand */
        return false;
    }

    /* it shouldn't be a part of any word */
    if t_iseq(ptr, b'-') || t_iseq(ptr, b'_') || t_isalnum_cstr(ptr) != 0 {
        return false;
    }

    loop {
        ptr = ptr.offset(pg_mblen_cstr(ptr) as isize);

        if *ptr == b'\0' as c_char {
            /* got end of string without operand */
            return false;
        }

        /*
         * Suppose, we found an operand, but could be a not correct operand.
         * So we still treat OR literal as operation with possibly incorrect
         * operand and will not search it as lexeme
         */
        if isspace(*ptr as c_uchar as c_int) == 0 {
            break;
        }
    }

    (*pstate).buf = (*pstate).buf.add(2);
    true
}

unsafe fn gettoken_query_standard(
    state: TSQueryParserState,
    operator: *mut int8,
    lenval: *mut c_int,
    strval: *mut *mut c_char,
    weight: *mut int16,
    prefix: *mut bool,
) -> ts_tokentype {
    pg_func!(gettoken_query_standard);
    *weight = 0;
    *prefix = false;

    loop {
        match (*state).state {
            WAITFIRSTOPERAND | WAITOPERAND => {
                if t_iseq((*state).buf, b'!') {
                    (*state).buf = (*state).buf.add(1);
                    (*state).state = WAITOPERAND;
                    *operator = OP_NOT as int8;
                    return PT_OPR;
                } else if t_iseq((*state).buf, b'(') {
                    (*state).buf = (*state).buf.add(1);
                    (*state).state = WAITOPERAND;
                    (*state).count = (*state).count.wrapping_add(1);
                    return PT_OPEN;
                } else if t_iseq((*state).buf, b':') {
                    /* generic syntax error message is fine */
                    return PT_ERR;
                } else if isspace(*(*state).buf as c_uchar as c_int) == 0 {
                    /*
                     * We rely on the tsvector parser to parse the value for
                     * us
                     */
                    reset_tsvector_parser((*state).valstate, (*state).buf);
                    if gettoken_tsvector(
                        (*state).valstate,
                        strval,
                        lenval,
                        null_mut(),
                        null_mut(),
                        &raw mut (*state).buf,
                    ) {
                        (*state).buf = get_modifiers((*state).buf, weight, prefix);
                        (*state).state = WAITOPERATOR;
                        return PT_VAL;
                    } else if SOFT_ERROR_OCCURRED((*state).escontext) {
                        /* gettoken_tsvector reported a soft error */
                        return PT_ERR;
                    } else if (*state).state == WAITFIRSTOPERAND {
                        return PT_END;
                    } else {
                        ereturn!(
                            (*state).escontext,
                            PT_ERR,
                            errcode(ERRCODE_SYNTAX_ERROR),
                            errmsg!("no operand in tsquery: \"%s\"", (*state).buffer)
                        );
                    }
                }
            }

            WAITOPERATOR => {
                if t_iseq((*state).buf, b'&') {
                    (*state).buf = (*state).buf.add(1);
                    (*state).state = WAITOPERAND;
                    *operator = OP_AND as int8;
                    return PT_OPR;
                } else if t_iseq((*state).buf, b'|') {
                    (*state).buf = (*state).buf.add(1);
                    (*state).state = WAITOPERAND;
                    *operator = OP_OR as int8;
                    return PT_OPR;
                } else if parse_phrase_operator(state, weight) {
                    /* weight var is used as storage for distance */
                    (*state).state = WAITOPERAND;
                    *operator = OP_PHRASE as int8;
                    return PT_OPR;
                } else if SOFT_ERROR_OCCURRED((*state).escontext) {
                    /* parse_phrase_operator reported a soft error */
                    return PT_ERR;
                } else if t_iseq((*state).buf, b')') {
                    (*state).buf = (*state).buf.add(1);
                    (*state).count = (*state).count.wrapping_sub(1);
                    return if (*state).count < 0 { PT_ERR } else { PT_CLOSE };
                } else if *(*state).buf == b'\0' as c_char {
                    return if (*state).count != 0 { PT_ERR } else { PT_END };
                } else if isspace(*(*state).buf as c_uchar as c_int) == 0 {
                    return PT_ERR;
                }
            }

            _ => {}
        }

        (*state).buf = (*state).buf.offset(pg_mblen_cstr((*state).buf) as isize);
    }
}

unsafe fn gettoken_query_websearch(
    state: TSQueryParserState,
    operator: *mut int8,
    lenval: *mut c_int,
    strval: *mut *mut c_char,
    weight: *mut int16,
    prefix: *mut bool,
) -> ts_tokentype {
    *weight = 0;
    *prefix = false;

    loop {
        match (*state).state {
            WAITFIRSTOPERAND | WAITOPERAND => {
                if t_iseq((*state).buf, b'-') {
                    (*state).buf = (*state).buf.add(1);
                    (*state).state = WAITOPERAND;

                    *operator = OP_NOT as int8;
                    return PT_OPR;
                } else if t_iseq((*state).buf, b'"') {
                    /* Everything in quotes is processed as a single token */

                    /* skip opening quote */
                    (*state).buf = (*state).buf.add(1);
                    *strval = (*state).buf;

                    /* iterate to the closing quote or end of the string */
                    while *(*state).buf != b'\0' as c_char && !t_iseq((*state).buf, b'"') {
                        (*state).buf = (*state).buf.add(1);
                    }
                    /* the ptrdiff_t difference is converted to int */
                    *lenval = (*state).buf.offset_from(*strval) as c_int;

                    /* skip closing quote if not end of the string */
                    if *(*state).buf != b'\0' as c_char {
                        (*state).buf = (*state).buf.add(1);
                    }

                    (*state).state = WAITOPERATOR;
                    (*state).count = (*state).count.wrapping_add(1);
                    return PT_VAL;
                } else if ISOPERATOR((*state).buf) {
                    /* ignore, else gettoken_tsvector() will raise an error */
                    (*state).buf = (*state).buf.add(1);
                    (*state).state = WAITOPERAND;
                    continue;
                } else if isspace(*(*state).buf as c_uchar as c_int) == 0 {
                    /*
                     * We rely on the tsvector parser to parse the value for
                     * us
                     */
                    reset_tsvector_parser((*state).valstate, (*state).buf);
                    if gettoken_tsvector(
                        (*state).valstate,
                        strval,
                        lenval,
                        null_mut(),
                        null_mut(),
                        &raw mut (*state).buf,
                    ) {
                        (*state).state = WAITOPERATOR;
                        return PT_VAL;
                    } else if SOFT_ERROR_OCCURRED((*state).escontext) {
                        /* gettoken_tsvector reported a soft error */
                        return PT_ERR;
                    } else if (*state).state == WAITFIRSTOPERAND {
                        return PT_END;
                    } else {
                        /* finally, we have to provide an operand */
                        pushStop(state as pg_sys::TSQueryParserState);
                        return PT_END;
                    }
                }
            }

            WAITOPERATOR => {
                if *(*state).buf == b'\0' as c_char {
                    return PT_END;
                } else if parse_or_operator(state) {
                    (*state).state = WAITOPERAND;
                    *operator = OP_OR as int8;
                    return PT_OPR;
                } else if ISOPERATOR((*state).buf) {
                    /* ignore other operators in this state too */
                    (*state).buf = (*state).buf.add(1);
                    continue;
                } else if isspace(*(*state).buf as c_uchar as c_int) == 0 {
                    /* insert implicit AND between operands */
                    (*state).state = WAITOPERAND;
                    *operator = OP_AND as int8;
                    return PT_OPR;
                }
            }

            _ => {}
        }

        (*state).buf = (*state).buf.offset(pg_mblen_cstr((*state).buf) as isize);
    }
}

#[allow(unused_variables)]
unsafe fn gettoken_query_plain(
    state: TSQueryParserState,
    operator: *mut int8,
    lenval: *mut c_int,
    strval: *mut *mut c_char,
    weight: *mut int16,
    prefix: *mut bool,
) -> ts_tokentype {
    *weight = 0;
    *prefix = false;

    if *(*state).buf == b'\0' as c_char {
        return PT_END;
    }

    *strval = (*state).buf;
    /* the size_t is converted to int by the assignment */
    *lenval = strlen((*state).buf) as c_int;
    (*state).buf = (*state).buf.offset(*lenval as isize);
    (*state).count = (*state).count.wrapping_add(1);
    PT_VAL
}

/*
 * Push an operator to state->polstr
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pushOperator(
    state: pg_sys::TSQueryParserState,
    oper: int8,
    distance: int16,
) {
    let state: TSQueryParserState = state as TSQueryParserState;
    let tmp: *mut QueryOperator;

    Assert!(
        oper as c_int == OP_NOT
            || oper as c_int == OP_AND
            || oper as c_int == OP_OR
            || oper as c_int == OP_PHRASE
    );

    tmp = palloc0_object::<QueryOperator>();
    (*tmp).type_ = QI_OPR as QueryItemType;
    (*tmp).oper = oper;
    /* the conditional is computed in int and stored into the int16 */
    (*tmp).distance = (if oper as c_int == OP_PHRASE {
        distance as c_int
    } else {
        0
    }) as int16;
    /* left is filled in later with findoprnd */

    (*state).polstr = lcons(tmp as *mut c_void, (*state).polstr);
}

unsafe fn pushValue_internal(
    state: TSQueryParserState,
    valcrc: pg_crc32,
    distance: c_int,
    lenval: c_int,
    weight: c_int,
    prefix: bool,
) {
    pg_func!(pushValue_internal);
    let tmp: *mut QueryOperand;

    if distance > MAXSTRPOS {
        /* ereturn(escontext,, ...): no dummy value in a void function */
        errsave!(
            (*state).escontext,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("value is too big in tsquery: \"%s\"", (*state).buffer)
        );
        return;
    }
    if lenval > MAXSTRLEN {
        /* ereturn(escontext,, ...): no dummy value in a void function */
        errsave!(
            (*state).escontext,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("operand is too long in tsquery: \"%s\"", (*state).buffer)
        );
        return;
    }

    tmp = palloc0_object::<QueryOperand>();
    (*tmp).type_ = QI_VAL as QueryItemType;
    /* the int is converted to the uint8 of weight */
    (*tmp).weight = weight as uint8;
    (*tmp).prefix = prefix;
    (*tmp).valcrc = valcrc as int32;
    /* stored into the 12-bit and 20-bit fields, keeping the low bits */
    QueryOperand::set_length_raw(tmp, lenval as uint32);
    QueryOperand::set_distance_raw(tmp, distance as uint32);

    (*state).polstr = lcons(tmp as *mut c_void, (*state).polstr);
}

/*
 * Push an operand to state->polstr.
 *
 * strval must point to a string equal to state->curop. lenval is the length
 * of the string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pushValue(
    state: pg_sys::TSQueryParserState,
    strval: *mut c_char,
    lenval: c_int,
    weight: int16,
    prefix: bool,
) {
    pg_func!(pushValue);
    let state: TSQueryParserState = state as TSQueryParserState;
    let mut valcrc: pg_crc32 = 0;

    if lenval > MAXSTRLEN {
        /* ereturn(escontext,, ...): no dummy value in a void function */
        errsave!(
            (*state).escontext,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("word is too long in tsquery: \"%s\"", (*state).buffer)
        );
        return;
    }

    INIT_LEGACY_CRC32(&raw mut valcrc);
    /* the int lenval is converted to uint32 */
    COMP_LEGACY_CRC32(&raw mut valcrc, strval, lenval as uint32);
    FIN_LEGACY_CRC32(&raw mut valcrc);
    /* the ptrdiff_t is converted to int, the int16 weight to int */
    pushValue_internal(
        state,
        valcrc,
        (*state).curop.offset_from((*state).op) as c_int,
        lenval,
        weight as c_int,
        prefix,
    );

    /* append the value string to state.op, enlarging buffer if needed first */
    /* computed in ptrdiff_t: the int operands are converted to it */
    while (*state)
        .curop
        .offset_from((*state).op)
        .wrapping_add(lenval as isize)
        .wrapping_add(1)
        >= (*state).lenop as isize
    {
        /* the ptrdiff_t is converted to int */
        let used: c_int = (*state).curop.offset_from((*state).op) as c_int;

        (*state).lenop = (*state).lenop.wrapping_mul(2);
        /* the int lenop is converted to Size by the call */
        (*state).op = repalloc((*state).op as *mut c_void, (*state).lenop as Size) as *mut c_char;
        (*state).curop = (*state).op.offset(used as isize);
    }
    /* the int lenval is converted to size_t by the call */
    memcpy(
        (*state).curop as *mut c_void,
        strval as *const c_void,
        lenval as usize,
    );
    (*state).curop = (*state).curop.offset(lenval as isize);
    *(*state).curop = b'\0' as c_char;
    (*state).curop = (*state).curop.add(1);
    (*state).sumlen = (*state)
        .sumlen
        .wrapping_add(lenval.wrapping_add(1 /* \0 */));
}

/*
 * Push a stopword placeholder to state->polstr
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pushStop(state: pg_sys::TSQueryParserState) {
    let state: TSQueryParserState = state as TSQueryParserState;
    let tmp: *mut QueryOperand;

    tmp = palloc0_object::<QueryOperand>();
    (*tmp).type_ = QI_VALSTOP as QueryItemType;

    (*state).polstr = lcons(tmp as *mut c_void, (*state).polstr);
}

const STACKDEPTH: c_int = 32;

#[repr(C)]
#[derive(Clone, Copy)]
struct OperatorElement {
    op: int8,
    distance: int16,
}

unsafe fn pushOpStack(
    state: TSQueryParserState,
    stack: *mut OperatorElement,
    lenstack: *mut c_int,
    op: int8,
    distance: int16,
) {
    pg_func!(pushOpStack);
    if *lenstack >= STACKDEPTH {
        /* ereturn(escontext,, ...): no dummy value in a void function */
        errsave!(
            (*state).escontext,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("tsquery is too complex")
        );
        return;
    }

    (*stack.offset(*lenstack as isize)).op = op;
    (*stack.offset(*lenstack as isize)).distance = distance;

    *lenstack += 1;
}

unsafe fn cleanOpStack(
    state: TSQueryParserState,
    stack: *mut OperatorElement,
    lenstack: *mut c_int,
    op: int8,
) {
    /* the int8 op is promoted to int */
    let opPriority: c_int = OP_PRIORITY(op as c_int);

    while *lenstack != 0 {
        /* NOT is right associative unlike to others */
        if (op as c_int != OP_NOT
            && opPriority > OP_PRIORITY((*stack.offset((*lenstack - 1) as isize)).op as c_int))
            || (op as c_int == OP_NOT
                && opPriority >= OP_PRIORITY((*stack.offset((*lenstack - 1) as isize)).op as c_int))
        {
            break;
        }

        *lenstack -= 1;
        pushOperator(
            state as pg_sys::TSQueryParserState,
            (*stack.offset(*lenstack as isize)).op,
            (*stack.offset(*lenstack as isize)).distance,
        );
    }
}

/*
 * Make polish (prefix) notation of query.
 *
 * See parse_tsquery for explanation of pushval.
 */
unsafe fn makepol(state: TSQueryParserState, pushval: PushFunction, opaque: *mut c_void) {
    pg_func!(makepol);
    let mut operator: int8 = 0;
    let mut type_: ts_tokentype;
    let mut lenval: c_int = 0;
    let mut strval: *mut c_char = null_mut();
    /* uninitialized in the C; every element is written before it is read */
    let mut opstack: [OperatorElement; STACKDEPTH as usize] =
        [OperatorElement { op: 0, distance: 0 }; STACKDEPTH as usize];
    let mut lenstack: c_int = 0;
    let mut weight: int16 = 0;
    let mut prefix: bool = false;

    /* since this function recurses, it could be driven to stack overflow */
    check_stack_depth();

    loop {
        type_ = (*state).gettoken.unwrap_unchecked()(
            state,
            &raw mut operator,
            &raw mut lenval,
            &raw mut strval,
            &raw mut weight,
            &raw mut prefix,
        );
        if type_ == PT_END {
            break;
        }
        match type_ {
            PT_VAL => {
                pushval.unwrap_unchecked()(
                    opaque,
                    state as pg_sys::TSQueryParserState,
                    strval,
                    lenval,
                    weight,
                    prefix,
                );
            }
            PT_OPR => {
                cleanOpStack(state, opstack.as_mut_ptr(), &raw mut lenstack, operator);
                pushOpStack(
                    state,
                    opstack.as_mut_ptr(),
                    &raw mut lenstack,
                    operator,
                    weight,
                );
            }
            PT_OPEN => {
                makepol(state, pushval, opaque);
            }
            PT_CLOSE => {
                cleanOpStack(
                    state,
                    opstack.as_mut_ptr(),
                    &raw mut lenstack,
                    OP_OR as int8, /* lowest */
                );
                return;
            }
            /* PT_ERR and default */
            _ => {
                /* don't overwrite a soft error saved by gettoken function */
                if !SOFT_ERROR_OCCURRED((*state).escontext) {
                    errsave!(
                        (*state).escontext,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!("syntax error in tsquery: \"%s\"", (*state).buffer)
                    );
                }
                return;
            }
        }
        /* detect soft error in pushval, pushOpStack, or recursion */
        if SOFT_ERROR_OCCURRED((*state).escontext) {
            return;
        }
    }

    cleanOpStack(
        state,
        opstack.as_mut_ptr(),
        &raw mut lenstack,
        OP_OR as int8, /* lowest */
    );
}

unsafe fn findoprnd_recurse(
    ptr: *mut QueryItem,
    pos: *mut uint32,
    nnodes: c_int,
    needcleanup: *mut bool,
) {
    pg_func!(findoprnd_recurse);
    /* since this function recurses, it could be driven to stack overflow. */
    check_stack_depth();

    /* the int nnodes is converted to uint32 for the comparison */
    if *pos >= nnodes as uint32 {
        elog!(ERROR, "malformed tsquery: operand not found");
    }

    if (*ptr.add(*pos as usize)).type_ as c_int == QI_VAL {
        *pos += 1;
    } else if (*ptr.add(*pos as usize)).type_ as c_int == QI_VALSTOP {
        *needcleanup = true; /* we'll have to remove stop words */
        *pos += 1;
    } else {
        Assert!((*ptr.add(*pos as usize)).type_ as c_int == QI_OPR);

        if (*ptr.add(*pos as usize)).qoperator.oper as c_int == OP_NOT {
            (*ptr.add(*pos as usize)).qoperator.left = 1; /* fixed offset */
            *pos += 1;

            /* process the only argument */
            findoprnd_recurse(ptr, pos, nnodes, needcleanup);
        } else {
            let curitem: *mut QueryOperator = &raw mut (*ptr.add(*pos as usize)).qoperator;
            /* the uint32 is converted to int */
            let tmp: c_int = *pos as c_int; /* save current position */

            Assert!(
                (*curitem).oper as c_int == OP_AND
                    || (*curitem).oper as c_int == OP_OR
                    || (*curitem).oper as c_int == OP_PHRASE
            );

            *pos += 1;

            /* process RIGHT argument */
            findoprnd_recurse(ptr, pos, nnodes, needcleanup);

            /* computed in uint32: the int tmp is converted to it */
            (*curitem).left = (*pos).wrapping_sub(tmp as uint32); /* set LEFT arg's offset */

            /* process LEFT argument */
            findoprnd_recurse(ptr, pos, nnodes, needcleanup);
        }
    }
}

/*
 * Fill in the left-fields previously left unfilled.
 * The input QueryItems must be in polish (prefix) notation.
 * Also, set *needcleanup to true if there are any QI_VALSTOP nodes.
 */
unsafe fn findoprnd(ptr: *mut QueryItem, size: c_int, needcleanup: *mut bool) {
    pg_func!(findoprnd);
    let mut pos: uint32;

    *needcleanup = false;
    pos = 0;
    findoprnd_recurse(ptr, &raw mut pos, size, needcleanup);

    /* the int size is converted to uint32 for the comparison */
    if pos != size as uint32 {
        elog!(ERROR, "malformed tsquery: extra nodes");
    }
}

/*
 * Parse the tsquery stored in "buf".
 *
 * Each value (operand) in the query is passed to pushval. pushval can
 * transform the simple value to an arbitrarily complex expression using
 * pushValue and pushOperator. It must push a single value with pushValue,
 * a complete expression with all operands, or a stopword placeholder
 * with pushStop, otherwise the prefix notation representation will be broken,
 * having an operator with no operand.
 *
 * opaque is passed on to pushval as is, pushval can use it to store its
 * private state.
 *
 * The pushval function can record soft errors via escontext.
 * Callers must check SOFT_ERROR_OCCURRED to detect that.
 *
 * A bitmask of flags (see ts_utils.h) and an error context object
 * can be provided as well.  If a soft error occurs, NULL is returned.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parse_tsquery(
    buf: *mut c_char,
    pushval: PushFunction,
    opaque: *mut c_void,
    flags: c_int,
    escontext: *mut Node,
) -> TSQuery {
    pg_func!(parse_tsquery);
    /*
     * Uninitialized in the C; every field is assigned below before it is
     * read.  All-zero is a valid value of each field.
     */
    let mut state: TSQueryParserStateData = MaybeUninit::zeroed().assume_init();
    let mut i: c_int;
    let mut query: TSQuery;
    let commonlen: c_int;
    let ptr: *mut QueryItem;
    let mut cell: *mut ListCell;
    let noisy: bool;
    let mut needcleanup: bool = false;
    let mut tsv_flags: c_int = P_TSV_OPR_IS_DELIM | P_TSV_IS_TSQUERY;

    /* plain should not be used with web */
    Assert!((flags & (P_TSQ_PLAIN | P_TSQ_WEB)) != (P_TSQ_PLAIN | P_TSQ_WEB));

    /* select suitable tokenizer */
    if (flags & P_TSQ_PLAIN) != 0 {
        state.gettoken = Some(gettoken_query_plain);
    } else if (flags & P_TSQ_WEB) != 0 {
        state.gettoken = Some(gettoken_query_websearch);
        tsv_flags |= P_TSV_IS_WEB;
    } else {
        state.gettoken = Some(gettoken_query_standard);
    }

    /* emit nuisance NOTICEs only if not doing soft errors */
    noisy = !(!escontext.is_null() && IsA(escontext, T_ErrorSaveContext));

    /* init state */
    state.buffer = buf;
    state.buf = buf;
    state.count = 0;
    state.state = WAITFIRSTOPERAND;
    state.polstr = NIL;
    state.escontext = escontext;

    /* init value parser's state */
    state.valstate = init_tsvector_parser(state.buffer, tsv_flags, escontext);

    /* init list of operand */
    state.sumlen = 0;
    state.lenop = 64;
    /* the int lenop is converted to Size by the call */
    state.op = palloc(state.lenop as Size) as *mut c_char;
    state.curop = state.op;
    *state.curop = b'\0' as c_char;

    /* parse query & make polish notation (postfix, but in reverse order) */
    makepol(&raw mut state, pushval, opaque);

    close_tsvector_parser(state.valstate);

    if SOFT_ERROR_OCCURRED(escontext) {
        return null_mut();
    }

    if state.polstr == NIL {
        if noisy {
            ereport!(
                NOTICE,
                errmsg!(
                    "text-search query doesn't contain lexemes: \"%s\"",
                    state.buffer
                )
            );
        }
        query = palloc(HDRSIZETQ) as TSQuery;
        SET_VARSIZE(query, HDRSIZETQ);
        (*query).size = 0;
        return query;
    }

    /* both int arguments are converted to size_t, as the macro's comparisons do */
    if TSQUERY_TOO_BIG(list_length(state.polstr) as usize, state.sumlen as usize) {
        ereturn!(
            escontext,
            null_mut(),
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("tsquery is too large")
        );
    }
    /* computed in size_t, converted to int by the assignment */
    commonlen = COMPUTESIZE(list_length(state.polstr), state.sumlen) as c_int;

    /* Pack the QueryItems in the final TSQuery struct to return to caller */
    /* the int commonlen is converted to Size by the calls */
    query = palloc0(commonlen as Size) as TSQuery;
    SET_VARSIZE(query, commonlen as Size);
    (*query).size = list_length(state.polstr);
    ptr = GETQUERY(query);

    /* Copy QueryItems to TSQuery */
    i = 0;
    foreach!(cell, state.polstr, {
        let item: *mut QueryItem = *lfirst(cell) as *mut QueryItem;

        match (*item).type_ as c_int {
            QI_VAL => {
                memcpy(
                    ptr.offset(i as isize) as *mut c_void,
                    item as *const c_void,
                    size_of::<QueryOperand>(),
                );
            }
            QI_VALSTOP => {
                (*ptr.offset(i as isize)).type_ = QI_VALSTOP as QueryItemType;
            }
            QI_OPR => {
                memcpy(
                    ptr.offset(i as isize) as *mut c_void,
                    item as *const c_void,
                    size_of::<QueryOperator>(),
                );
            }
            _ => {
                elog!(
                    ERROR,
                    "unrecognized QueryItem type: %d",
                    (*item).type_ as c_int
                );
            }
        }
        i += 1;
    });

    /* Copy all the operand strings to TSQuery */
    /* the int sumlen is converted to size_t by the call */
    memcpy(
        GETOPERAND(query) as *mut c_void,
        state.op as *const c_void,
        state.sumlen as usize,
    );
    pfree(state.op as *mut c_void);

    /*
     * Set left operand pointers for every operator.  While we're at it,
     * detect whether there are any QI_VALSTOP nodes.
     */
    findoprnd(ptr, (*query).size, &raw mut needcleanup);

    /*
     * If there are QI_VALSTOP nodes, delete them and simplify the tree.
     */
    if needcleanup {
        query = cleanup_tsquery_stopwords(query, noisy);
    }

    query
}

/*
 * Static in the C, but passed to parse_tsquery() as a PushFunction, a C
 * function pointer, so it has the C ABI.
 */
#[allow(unused_variables)]
unsafe extern "C" fn pushval_asis(
    opaque: *mut c_void,
    state: pg_sys::TSQueryParserState,
    strval: *mut c_char,
    lenval: c_int,
    weight: int16,
    prefix: bool,
) {
    pushValue(state, strval, lenval, weight, prefix);
}

/*
 * in without morphology
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsqueryin(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;

    TSQueryGetDatum(parse_tsquery(
        in_,
        Some(pushval_asis),
        null_mut(),
        0,
        escontext,
    ))
}

/*
 * out function
 */
#[allow(clippy::upper_case_acronyms)] /* the C's name */
#[repr(C)]
struct INFIX {
    curpol: *mut QueryItem,
    buf: *mut c_char,
    cur: *mut c_char,
    op: *mut c_char,
    buflen: c_int,
}

/* Makes sure inf->buf is large enough for adding 'addsize' bytes */
/*
 * The comparison is computed in ptrdiff_t, the type of cur - buf: an int
 * addsize is converted to it.  Each caller computes addsize in the type the
 * C expression has there and writes the conversion.
 */
unsafe fn RESIZEBUF(inf: *mut INFIX, addsize: isize) {
    while (*inf)
        .cur
        .offset_from((*inf).buf)
        .wrapping_add(addsize)
        .wrapping_add(1)
        >= (*inf).buflen as isize
    {
        /* the ptrdiff_t is converted to int */
        let len: c_int = (*inf).cur.offset_from((*inf).buf) as c_int;
        (*inf).buflen = (*inf).buflen.wrapping_mul(2);
        /* the int buflen is converted to Size by the call */
        (*inf).buf = repalloc((*inf).buf as *mut c_void, (*inf).buflen as Size) as *mut c_char;
        (*inf).cur = (*inf).buf.offset(len as isize);
    }
}

/*
 * recursively traverse the tree and
 * print it in infix (human-readable) form
 */
unsafe fn infix(in_: *mut INFIX, parentPriority: c_int, rightPhraseOp: bool) {
    pg_func!(infix);
    /* since this function recurses, it could be driven to stack overflow. */
    check_stack_depth();

    if (*(*in_).curpol).type_ as c_int == QI_VAL {
        let curpol: *mut QueryOperand = &raw mut (*(*in_).curpol).qoperand;
        /* distance is a 20-bit field of a uint32, promoted to int */
        let mut op: *mut c_char = (*in_)
            .op
            .offset(QueryOperand::distance_raw(curpol) as c_int as isize);
        let mut clen: c_int;

        /*
         * length is a 12-bit field of a uint32, promoted to int; the sum is
         * computed in int
         */
        RESIZEBUF(
            in_,
            (QueryOperand::length_raw(curpol) as c_int)
                .wrapping_mul(pg_database_encoding_max_length().wrapping_add(1))
                .wrapping_add(2)
                .wrapping_add(6) as isize,
        );
        *(*in_).cur = b'\'' as c_char;
        (*in_).cur = (*in_).cur.add(1);
        while *op != 0 {
            if t_iseq(op, b'\'') {
                *(*in_).cur = b'\'' as c_char;
                (*in_).cur = (*in_).cur.add(1);
            } else if t_iseq(op, b'\\') {
                *(*in_).cur = b'\\' as c_char;
                (*in_).cur = (*in_).cur.add(1);
            }

            clen = ts_copychar_cstr((*in_).cur, op);
            op = op.offset(clen as isize);
            (*in_).cur = (*in_).cur.offset(clen as isize);
        }
        *(*in_).cur = b'\'' as c_char;
        (*in_).cur = (*in_).cur.add(1);
        if (*curpol).weight != 0 || (*curpol).prefix {
            *(*in_).cur = b':' as c_char;
            (*in_).cur = (*in_).cur.add(1);
            if (*curpol).prefix {
                *(*in_).cur = b'*' as c_char;
                (*in_).cur = (*in_).cur.add(1);
            }
            if ((*curpol).weight as c_int & (1 << 3)) != 0 {
                *(*in_).cur = b'A' as c_char;
                (*in_).cur = (*in_).cur.add(1);
            }
            if ((*curpol).weight as c_int & (1 << 2)) != 0 {
                *(*in_).cur = b'B' as c_char;
                (*in_).cur = (*in_).cur.add(1);
            }
            if ((*curpol).weight as c_int & (1 << 1)) != 0 {
                *(*in_).cur = b'C' as c_char;
                (*in_).cur = (*in_).cur.add(1);
            }
            if ((*curpol).weight as c_int & 1) != 0 {
                *(*in_).cur = b'D' as c_char;
                (*in_).cur = (*in_).cur.add(1);
            }
        }
        *(*in_).cur = b'\0' as c_char;
        (*in_).curpol = (*in_).curpol.add(1);
    } else if (*(*in_).curpol).qoperator.oper as c_int == OP_NOT {
        let priority: c_int = QO_PRIORITY((*in_).curpol);

        if priority < parentPriority {
            RESIZEBUF(in_, 2);
            sprintf!((*in_).cur, "( ");
            (*in_).cur = strchr((*in_).cur, b'\0' as c_int);
        }
        RESIZEBUF(in_, 1);
        *(*in_).cur = b'!' as c_char;
        (*in_).cur = (*in_).cur.add(1);
        *(*in_).cur = b'\0' as c_char;
        (*in_).curpol = (*in_).curpol.add(1);

        infix(in_, priority, false);
        if priority < parentPriority {
            RESIZEBUF(in_, 2);
            sprintf!((*in_).cur, " )");
            (*in_).cur = strchr((*in_).cur, b'\0' as c_int);
        }
    } else {
        let op: int8 = (*(*in_).curpol).qoperator.oper;
        let priority: c_int = QO_PRIORITY((*in_).curpol);
        let distance: int16 = (*(*in_).curpol).qoperator.distance;
        let mut nrm: INFIX = INFIX {
            curpol: null_mut(),
            buf: null_mut(),
            cur: null_mut(),
            op: null_mut(),
            buflen: 0,
        };
        let mut needParenthesis: bool = false;

        (*in_).curpol = (*in_).curpol.add(1);
        if priority < parentPriority ||
            /* phrase operator depends on order */
            (op as c_int == OP_PHRASE && rightPhraseOp)
        {
            needParenthesis = true;
            RESIZEBUF(in_, 2);
            sprintf!((*in_).cur, "( ");
            (*in_).cur = strchr((*in_).cur, b'\0' as c_int);
        }

        nrm.curpol = (*in_).curpol;
        nrm.op = (*in_).op;
        nrm.buflen = 16;
        /* the int buflen is converted to Size by the call */
        nrm.buf = palloc_array::<c_char>(nrm.buflen as Size);
        nrm.cur = nrm.buf;

        /* get right operand */
        infix(&raw mut nrm, priority, op as c_int == OP_PHRASE);

        /* get & print left operand */
        (*in_).curpol = nrm.curpol;
        infix(in_, priority, false);

        /* print operator & right operand */
        /* the int constant is added to the ptrdiff_t, in ptrdiff_t */
        RESIZEBUF(
            in_,
            ((3 + (2 + 10/* distance */)) as isize).wrapping_add(nrm.cur.offset_from(nrm.buf)),
        );
        match op as c_int {
            OP_OR => {
                sprintf!((*in_).cur, " | %s", nrm.buf);
            }
            OP_AND => {
                sprintf!((*in_).cur, " & %s", nrm.buf);
            }
            OP_PHRASE => {
                if distance != 1 {
                    /* the int16 distance is promoted to int */
                    sprintf!((*in_).cur, " <%d> %s", distance as c_int, nrm.buf);
                } else {
                    sprintf!((*in_).cur, " <-> %s", nrm.buf);
                }
            }
            _ => {
                /* OP_NOT is handled in above if-branch */
                elog!(ERROR, "unrecognized operator type: %d", op as c_int);
            }
        }
        (*in_).cur = strchr((*in_).cur, b'\0' as c_int);
        pfree(nrm.buf as *mut c_void);

        if needParenthesis {
            RESIZEBUF(in_, 2);
            sprintf!((*in_).cur, " )");
            (*in_).cur = strchr((*in_).cur, b'\0' as c_int);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsqueryout(fcinfo: FunctionCallInfo) -> Datum {
    let query: TSQuery = PG_GETARG_TSQUERY(fcinfo, 0);
    let mut nrm: INFIX = INFIX {
        curpol: null_mut(),
        buf: null_mut(),
        cur: null_mut(),
        op: null_mut(),
        buflen: 0,
    };

    if (*query).size == 0 {
        let b: *mut c_char = palloc(1) as *mut c_char;

        *b = b'\0' as c_char;
        return PointerGetDatum(b);
    }
    nrm.curpol = GETQUERY(query);
    nrm.buflen = 32;
    /* the int buflen is converted to Size by the call */
    nrm.buf = palloc_array::<c_char>(nrm.buflen as Size);
    nrm.cur = nrm.buf;
    *nrm.cur = b'\0' as c_char;
    nrm.op = GETOPERAND(query);
    infix(&raw mut nrm, -1 /* lowest priority */, false);

    PG_FREE_IF_COPY(fcinfo, query, 0);
    CStringGetDatum(nrm.buf)
}

/*
 * Binary Input / Output functions. The binary format is as follows:
 *
 * uint32	 number of operators/operands in the query
 *
 * Followed by the operators and operands, in prefix notation. For each
 * operand:
 *
 * uint8	type, QI_VAL
 * uint8	weight
 * uint8	prefix
 *			operand text in client encoding, null-terminated
 *
 * For each operator:
 *
 * uint8	type, QI_OPR
 * uint8	operator, one of OP_AND, OP_PHRASE OP_OR, OP_NOT.
 * uint16	distance (only for OP_PHRASE)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsquerysend(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(tsquerysend);
    let query: TSQuery = PG_GETARG_TSQUERY(fcinfo, 0);
    let mut buf: MaybeUninit<StringInfoData> = MaybeUninit::uninit();
    let mut i: c_int;
    let mut item: *mut QueryItem = GETQUERY(query);

    pq_begintypsend(buf.as_mut_ptr());

    /* the int32 size is converted to the uint32 parameter */
    pq_sendint32(buf.as_mut_ptr(), (*query).size as uint32);
    i = 0;
    while i < (*query).size {
        /* the int8 type is converted to the uint8 parameter */
        pq_sendint8(buf.as_mut_ptr(), (*item).type_ as uint8);

        match (*item).type_ as c_int {
            QI_VAL => {
                pq_sendint8(buf.as_mut_ptr(), (*item).qoperand.weight);
                /* the bool is converted to the uint8 parameter */
                pq_sendint8(buf.as_mut_ptr(), (*item).qoperand.prefix as uint8);
                /* distance is a 20-bit field of a uint32, promoted to int */
                pq_sendstring(
                    buf.as_mut_ptr(),
                    GETOPERAND(query).offset(
                        QueryOperand::distance_raw(&raw const (*item).qoperand) as c_int as isize,
                    ),
                );
            }
            QI_OPR => {
                /* the int8 oper is converted to the uint8 parameter */
                pq_sendint8(buf.as_mut_ptr(), (*item).qoperator.oper as uint8);
                if (*item).qoperator.oper as c_int == OP_PHRASE {
                    /* the int16 distance is converted to the uint16 parameter */
                    pq_sendint16(buf.as_mut_ptr(), (*item).qoperator.distance as uint16);
                }
            }
            _ => {
                elog!(
                    ERROR,
                    "unrecognized tsquery node type: %d",
                    (*item).type_ as c_int
                );
            }
        }
        item = item.add(1);
        i += 1;
    }

    PG_FREE_IF_COPY(fcinfo, query, 0);

    /* PG_RETURN_BYTEA_P() */
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsqueryrecv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(tsqueryrecv);
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let mut query: TSQuery;
    let mut i: c_int;
    let len: c_int;
    let mut item: *mut QueryItem;
    let mut datalen: c_int;
    let mut ptr: *mut c_char;
    let size: uint32;
    let operands: *mut *const c_char;
    let mut needcleanup: bool = false;

    size = pq_getmsgint(buf, size_of::<uint32>() as c_int);
    if size as usize > (MaxAllocSize / size_of::<QueryItem>()) {
        elog!(ERROR, "invalid size of tsquery");
    }

    /* Allocate space to temporarily hold operand strings */
    /* computed in size_t: the uint32 size is converted to it */
    operands = palloc((size as usize).wrapping_mul(size_of::<*mut c_char>())) as *mut *const c_char;

    /* Allocate space for all the QueryItems. */
    /* computed in size_t, converted to int by the assignment */
    len = HDRSIZETQ.wrapping_add(size_of::<QueryItem>().wrapping_mul(size as usize)) as c_int;
    /* the int len is converted to Size by the call */
    query = palloc0(len as Size) as TSQuery;
    /* the uint32 is converted to the int32 of size */
    (*query).size = size as int32;
    item = GETQUERY(query);

    datalen = 0;
    i = 0;
    /* the int i is converted to uint32 for the comparison */
    while (i as uint32) < size {
        (*item).type_ = pq_getmsgint(buf, size_of::<int8>() as c_int) as int8;

        if (*item).type_ as c_int == QI_VAL {
            let val_len: usize; /* length after recoding to server
             * encoding */
            let weight: uint8;
            let prefix: uint8;
            let val: *const c_char;
            let mut valcrc: pg_crc32 = 0;

            weight = pq_getmsgint(buf, size_of::<uint8>() as c_int) as uint8;
            prefix = pq_getmsgint(buf, size_of::<uint8>() as c_int) as uint8;
            val = pq_getmsgstring(buf);
            val_len = strlen(val);

            /* Sanity checks */

            if weight > 0xF {
                elog!(ERROR, "invalid tsquery: invalid weight bitmap");
            }

            if val_len == 0 {
                elog!(ERROR, "invalid tsquery: empty operand");
            }

            /* MAXSTRLEN is an int, converted to size_t by the comparison */
            if val_len > MAXSTRLEN as usize {
                elog!(ERROR, "invalid tsquery: operand too long");
            }

            if datalen > MAXSTRPOS {
                elog!(ERROR, "invalid tsquery: total operand length exceeded");
            }

            /* Looks valid. */

            INIT_LEGACY_CRC32(&raw mut valcrc);
            /* the size_t val_len is converted to uint32 */
            COMP_LEGACY_CRC32(&raw mut valcrc, val, val_len as uint32);
            FIN_LEGACY_CRC32(&raw mut valcrc);

            (*item).qoperand.weight = weight;
            (*item).qoperand.prefix = prefix != 0;
            (*item).qoperand.valcrc = valcrc as int32;
            /* stored into the 12-bit and 20-bit fields, keeping the low bits */
            QueryOperand::set_length_raw(&raw mut (*item).qoperand, val_len as uint32);
            QueryOperand::set_distance_raw(&raw mut (*item).qoperand, datalen as uint32);

            /*
             * Operand strings are copied to the final struct after this loop;
             * here we just collect them to an array
             */
            *operands.offset(i as isize) = val;

            /* computed in size_t, converted back to int by the assignment */
            datalen = (datalen as usize)
                .wrapping_add(val_len.wrapping_add(1)) /* + 1 for the '\0' terminator */
                as c_int;
        } else if (*item).type_ as c_int == QI_OPR {
            let oper: int8;

            oper = pq_getmsgint(buf, size_of::<int8>() as c_int) as int8;
            if oper as c_int != OP_NOT
                && oper as c_int != OP_OR
                && oper as c_int != OP_AND
                && oper as c_int != OP_PHRASE
            {
                elog!(
                    ERROR,
                    "invalid tsquery: unrecognized operator type %d",
                    oper as c_int
                );
            }
            /* computed in uint32: the int i is converted to it */
            if i as uint32 == size.wrapping_sub(1) {
                elog!(ERROR, "invalid pointer to right operand");
            }

            (*item).qoperator.oper = oper;
            if oper as c_int == OP_PHRASE {
                let dist: c_uint = pq_getmsgint(buf, size_of::<int16>() as c_int);

                /* MAXENTRYPOS is an int, converted to unsigned int */
                if dist > MAXENTRYPOS as c_uint {
                    elog!(ERROR, "invalid tsquery: invalid phrase distance %u", dist);
                }
                (*item).qoperator.distance = dist as int16;
            }
        } else {
            elog!(
                ERROR,
                "unrecognized tsquery node type: %d",
                (*item).type_ as c_int
            );
        }

        item = item.add(1);
        i += 1;
    }

    /* Enlarge buffer to make room for the operand values. */
    /* the int sum is converted to Size by the call */
    query = repalloc(query as *mut c_void, len.wrapping_add(datalen) as Size) as TSQuery;
    item = GETQUERY(query);
    ptr = GETOPERAND(query);

    /*
     * Fill in the left-pointers. Checks that the tree is well-formed as a
     * side-effect.
     */
    if size > 0 {
        /* the uint32 size is converted to the int parameter */
        findoprnd(item, size as c_int, &raw mut needcleanup);

        /* Can't have found any QI_VALSTOP nodes */
        Assert!(!needcleanup);
    }

    /* Copy operands to output struct */
    i = 0;
    while (i as uint32) < size {
        if (*item).type_ as c_int == QI_VAL {
            /*
             * length is a 12-bit field of a uint32, promoted to int; the int
             * sum is converted to size_t by the call
             */
            memcpy(
                ptr as *mut c_void,
                *operands.offset(i as isize) as *const c_void,
                (QueryOperand::length_raw(&raw const (*item).qoperand) as c_int + 1) as usize,
            );
            ptr = ptr.offset(
                (QueryOperand::length_raw(&raw const (*item).qoperand) as c_int + 1) as isize,
            );
        }
        item = item.add(1);
        i += 1;
    }

    pfree(operands as *mut c_void);

    Assert!(ptr.offset_from(GETOPERAND(query)) == datalen as isize);

    /* the int sum is converted to Size by the call */
    SET_VARSIZE(query, len.wrapping_add(datalen) as Size);

    TSQueryGetDatum(query)
}

/*
 * debug function, used only for view query
 * which will be executed in non-leaf pages in index
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsquerytree(fcinfo: FunctionCallInfo) -> Datum {
    let query: TSQuery = PG_GETARG_TSQUERY(fcinfo, 0);
    let mut nrm: INFIX = INFIX {
        curpol: null_mut(),
        buf: null_mut(),
        cur: null_mut(),
        op: null_mut(),
        buflen: 0,
    };
    let res: *mut text;
    let q: *mut QueryItem;
    let mut len: c_int = 0;

    if (*query).size == 0 {
        /* the int32 VARHDRSZ is converted to Size by the calls */
        res = palloc(VARHDRSZ as Size) as *mut text;
        SET_VARSIZE(res, VARHDRSZ as Size);
        return PointerGetDatum(res);
    }

    q = clean_NOT(GETQUERY(query), &raw mut len);

    if q.is_null() {
        res = cstring_to_text(c"T".as_ptr());
    } else {
        nrm.curpol = q;
        nrm.buflen = 32;
        /* the int buflen is converted to Size by the call */
        nrm.buf = palloc_array::<c_char>(nrm.buflen as Size);
        nrm.cur = nrm.buf;
        *nrm.cur = b'\0' as c_char;
        nrm.op = GETOPERAND(query);
        infix(&raw mut nrm, -1, false);
        /* the ptrdiff_t is converted to the int parameter */
        res = cstring_to_text_with_len(nrm.buf, nrm.cur.offset_from(nrm.buf) as c_int);
        pfree(q as *mut c_void);
    }

    PG_FREE_IF_COPY(fcinfo, query, 0);

    /* PG_RETURN_TEXT_P() */
    PointerGetDatum(res)
}
