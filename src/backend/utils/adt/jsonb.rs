/*-------------------------------------------------------------------------
 *
 * jsonb.rs
 *		I/O routines for jsonb type
 *
 * Copyright (c) 2014-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/jsonb.rs
 *
 * Ported from jsonb.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{CStr, c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset, strlen};
use pg_sys::*;

pg_check_decl!(jsonb_in(_));
pg_check_decl!(jsonb_recv(_));
pg_check_decl!(jsonb_out(_));
pg_check_decl!(jsonb_send(_));
pg_check_decl!(jsonb_from_text(_, _));
pg_check_decl!(JsonbTypeName(_));
pg_check_decl!(jsonb_typeof(_));
pg_check_decl!(JsonbToCString(_, _, _));
pg_check_decl!(JsonbToCStringIndent(_, _, _));
pg_check_decl!(to_jsonb_is_immutable(_));
pg_check_decl!(to_jsonb(_));
pg_check_decl!(datum_to_jsonb(_, _, _));
pg_check_decl!(jsonb_build_object_worker(_, _, _, _, _, _));
pg_check_decl!(jsonb_build_object(_));
pg_check_decl!(jsonb_build_object_noargs(_));
pg_check_decl!(jsonb_build_array_worker(_, _, _, _, _));
pg_check_decl!(jsonb_build_array(_));
pg_check_decl!(jsonb_build_array_noargs(_));
pg_check_decl!(jsonb_object(_));
pg_check_decl!(jsonb_object_two_arg(_));
pg_check_decl!(jsonb_agg_transfn(_));
pg_check_decl!(jsonb_agg_strict_transfn(_));
pg_check_decl!(jsonb_agg_finalfn(_));
pg_check_decl!(jsonb_object_agg_transfn(_));
pg_check_decl!(jsonb_object_agg_strict_transfn(_));
pg_check_decl!(jsonb_object_agg_unique_transfn(_));
pg_check_decl!(jsonb_object_agg_unique_strict_transfn(_));
pg_check_decl!(jsonb_object_agg_finalfn(_));
pg_check_decl!(JsonbExtractScalar(_, _));
pg_check_decl!(jsonb_bool(_));
pg_check_decl!(jsonb_numeric(_));
pg_check_decl!(jsonb_int2(_));
pg_check_decl!(jsonb_int4(_));
pg_check_decl!(jsonb_int8(_));
pg_check_decl!(jsonb_float4(_));
pg_check_decl!(jsonb_float8(_));
pg_check_decl!(JsonbUnquote(_));

#[repr(C)]
struct JsonbAggState {
    pstate: JsonbInState,
    key_category: JsonTypeCategory,
    key_output_func: Oid,
    val_category: JsonTypeCategory,
    val_output_func: Oid,
}

/*
 * jsonb type input function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_in(fcinfo: FunctionCallInfo) -> Datum {
    let json: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);

    /* strlen's size_t is converted to the int parameter */
    jsonb_from_cstring(json, strlen(json) as c_int, false, (*fcinfo).context)
}

/*
 * jsonb type recv function
 *
 * The type is sent as text in binary mode, so this is almost the same
 * as the input function, but it's prefixed with a version number so we
 * can change the binary format sent in future if necessary. For now,
 * only version 1 is supported.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_recv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(jsonb_recv);
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    /* pq_getmsgint's unsigned int is converted to int */
    let version: c_int = pq_getmsgint(buf, 1) as c_int;
    let str: *mut c_char;
    let mut nbytes: c_int = 0;

    if version == 1 {
        str = pq_getmsgtext(buf, (*buf).len.wrapping_sub((*buf).cursor), &raw mut nbytes);
    } else {
        elog!(ERROR, "unsupported jsonb version number %d", version);
    }

    jsonb_from_cstring(str, nbytes, false, null_mut())
}

/*
 * jsonb type output function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_out(fcinfo: FunctionCallInfo) -> Datum {
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let out: *mut c_char;

    /* VARSIZE is converted to the int parameter */
    out = JsonbToCString(null_mut(), &raw mut (*jb).root, VARSIZE(jb) as c_int);

    CStringGetDatum(out)
}

/*
 * jsonb type send function
 *
 * Just send jsonb as a version number, then a string of text
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_send(fcinfo: FunctionCallInfo) -> Datum {
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let mut jtext = MaybeUninit::<StringInfoData>::uninit();
    let version: c_int = 1;

    initStringInfo(jtext.as_mut_ptr());
    let _ = JsonbToCString(
        jtext.as_mut_ptr(),
        &raw mut (*jb).root,
        VARSIZE(jb) as c_int,
    );

    pq_begintypsend(buf.as_mut_ptr());
    /* version (int) is converted to the uint8 parameter */
    pq_sendint8(buf.as_mut_ptr(), version as uint8);
    pq_sendtext(
        buf.as_mut_ptr(),
        (*jtext.as_ptr()).data,
        (*jtext.as_ptr()).len,
    );
    pfree((*jtext.as_ptr()).data as *mut c_void);

    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*
 * jsonb_from_text
 *
 * Turns json text string into a jsonb Datum.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_from_text(js: *mut text, unique_keys: bool) -> Datum {
    jsonb_from_cstring(
        VARDATA_ANY(js),
        VARSIZE_ANY_EXHDR(js) as c_int,
        unique_keys,
        null_mut(),
    )
}

/*
 * Get the type name of a jsonb container.
 */
unsafe fn JsonbContainerTypeName(jbc: *mut JsonbContainer) -> *const c_char {
    pg_func!(JsonbContainerTypeName);
    let mut scalar: JsonbValue = zeroed(); /* uninitialized in the C */

    if JsonbExtractScalar(jbc, &raw mut scalar) {
        JsonbTypeName(&raw mut scalar)
    } else if JsonContainerIsArray(jbc) {
        c"array".as_ptr()
    } else if JsonContainerIsObject(jbc) {
        c"object".as_ptr()
    } else {
        elog!(ERROR, "invalid jsonb container type: 0x%08x", (*jbc).header);
        /* return "unknown"; not reached */
    }
}

/*
 * Get the type name of a jsonb value.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsonbTypeName(val: *mut JsonbValue) -> *const c_char {
    pg_func!(JsonbTypeName);
    match (*val).type_ {
        jbvBinary => JsonbContainerTypeName((*val).val.binary.data),
        jbvObject => c"object".as_ptr(),
        jbvArray => c"array".as_ptr(),
        jbvNumeric => c"number".as_ptr(),
        jbvString => c"string".as_ptr(),
        jbvBool => c"boolean".as_ptr(),
        jbvNull => c"null".as_ptr(),
        jbvDatetime => {
            /* the case labels are int constants converted to Oid */
            match (*val).val.datetime.typid {
                t if t == DATEOID as Oid => c"date".as_ptr(),
                t if t == TIMEOID as Oid => c"time without time zone".as_ptr(),
                t if t == TIMETZOID as Oid => c"time with time zone".as_ptr(),
                t if t == TIMESTAMPOID as Oid => c"timestamp without time zone".as_ptr(),
                t if t == TIMESTAMPTZOID as Oid => c"timestamp with time zone".as_ptr(),
                _ => {
                    /* the Oid is passed for %d */
                    elog!(
                        ERROR,
                        "unrecognized jsonb value datetime type: %d",
                        (*val).val.datetime.typid as c_int
                    );
                }
            }
            /* return "unknown"; not reached */
        }
        _ => {
            /* the enum is passed for %d */
            elog!(
                ERROR,
                "unrecognized jsonb value type: %d",
                (*val).type_ as c_int
            );
            /* return "unknown"; not reached */
        }
    }
}

/*
 * SQL function jsonb_typeof(jsonb) -> text
 *
 * This function is here because the analog json function is in json.c, since
 * it uses the json parser internals not exposed elsewhere.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_typeof(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let result: *const c_char = JsonbContainerTypeName(&raw mut (*in_).root);

    PointerGetDatum(cstring_to_text(result))
}

/*
 * jsonb_from_cstring
 *
 * Turns json string into a jsonb Datum.
 *
 * Uses the json parser (with hooks) to construct a jsonb.
 *
 * If escontext points to an ErrorSaveContext, errors are reported there
 * instead of being thrown.
 */
#[inline]
unsafe fn jsonb_from_cstring(
    json: *mut c_char,
    len: c_int,
    unique_keys: bool,
    escontext: *mut Node,
) -> Datum {
    let mut lex = MaybeUninit::<JsonLexContext>::uninit();
    let mut state = MaybeUninit::<JsonbInState>::uninit();
    let mut sem = MaybeUninit::<JsonSemAction>::uninit();

    memset(
        state.as_mut_ptr() as *mut c_void,
        0,
        size_of::<JsonbInState>(),
    );
    memset(
        sem.as_mut_ptr() as *mut c_void,
        0,
        size_of::<JsonSemAction>(),
    );
    /* len (int) is converted to the size_t parameter */
    makeJsonLexContextCstringLen(
        lex.as_mut_ptr(),
        json,
        len as usize,
        GetDatabaseEncoding(),
        true,
    );

    (*state.as_mut_ptr()).unique_keys = unique_keys;
    (*state.as_mut_ptr()).escontext = escontext;
    (*sem.as_mut_ptr()).semstate = state.as_mut_ptr() as *mut c_void;

    (*sem.as_mut_ptr()).object_start = Some(jsonb_in_object_start);
    (*sem.as_mut_ptr()).array_start = Some(jsonb_in_array_start);
    (*sem.as_mut_ptr()).object_end = Some(jsonb_in_object_end);
    (*sem.as_mut_ptr()).array_end = Some(jsonb_in_array_end);
    (*sem.as_mut_ptr()).scalar = Some(jsonb_in_scalar);
    (*sem.as_mut_ptr()).object_field_start = Some(jsonb_in_object_field_start);

    if !pg_parse_json_or_errsave(lex.as_mut_ptr(), sem.as_ptr(), escontext) {
        return 0 as Datum;
    }

    /* after parsing, the result field has the composed jsonb structure */
    PointerGetDatum(JsonbValueToJsonb((*state.as_ptr()).result))
}

unsafe fn checkStringLen(len: usize, escontext: *mut Node) -> bool {
    pg_func!(checkStringLen);
    /* JENTRY_OFFLENMASK (int) is converted to size_t for the comparison */
    if len > JENTRY_OFFLENMASK as usize {
        ereturn!(
            escontext,
            false,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("string too long to represent as jsonb string"),
            errdetail!(
                "Due to an implementation restriction, jsonb strings cannot exceed %d bytes.",
                JENTRY_OFFLENMASK
            )
        );
    }

    true
}

unsafe extern "C" fn jsonb_in_object_start(pstate: *mut c_void) -> JsonParseErrorType {
    let _state: *mut JsonbInState = pstate as *mut JsonbInState;

    pushJsonbValue(_state, WJB_BEGIN_OBJECT, null_mut());
    (*(*_state).parseState).unique_keys = (*_state).unique_keys;

    JSON_SUCCESS
}

unsafe extern "C" fn jsonb_in_object_end(pstate: *mut c_void) -> JsonParseErrorType {
    let _state: *mut JsonbInState = pstate as *mut JsonbInState;

    pushJsonbValue(_state, WJB_END_OBJECT, null_mut());

    JSON_SUCCESS
}

unsafe extern "C" fn jsonb_in_array_start(pstate: *mut c_void) -> JsonParseErrorType {
    let _state: *mut JsonbInState = pstate as *mut JsonbInState;

    pushJsonbValue(_state, WJB_BEGIN_ARRAY, null_mut());

    JSON_SUCCESS
}

unsafe extern "C" fn jsonb_in_array_end(pstate: *mut c_void) -> JsonParseErrorType {
    let _state: *mut JsonbInState = pstate as *mut JsonbInState;

    pushJsonbValue(_state, WJB_END_ARRAY, null_mut());

    JSON_SUCCESS
}

unsafe extern "C" fn jsonb_in_object_field_start(
    pstate: *mut c_void,
    fname: *mut c_char,
    isnull: bool,
) -> JsonParseErrorType {
    let _ = isnull;
    let _state: *mut JsonbInState = pstate as *mut JsonbInState;
    let mut v: JsonbValue = zeroed(); /* uninitialized in the C */

    Assert!(!fname.is_null());
    v.type_ = jbvString;
    /* strlen's size_t is converted to int */
    v.val.string.len = strlen(fname) as c_int;
    /* and the int back to checkStringLen's size_t */
    if !checkStringLen(v.val.string.len as usize, (*_state).escontext) {
        return JSON_SEM_ACTION_FAILED;
    }
    v.val.string.val = fname;

    pushJsonbValue(_state, WJB_KEY, &raw mut v);

    JSON_SUCCESS
}

unsafe fn jsonb_put_escaped_value(out: StringInfo, scalarVal: *mut JsonbValue) {
    pg_func!(jsonb_put_escaped_value);
    match (*scalarVal).type_ {
        jbvNull => {
            appendBinaryStringInfo(out, c"null".as_ptr() as *const c_void, 4);
        }
        jbvString => {
            escape_json_with_len(
                out,
                (*scalarVal).val.string.val,
                (*scalarVal).val.string.len,
            );
        }
        jbvNumeric => {
            appendStringInfoString(
                out,
                DatumGetCString(DirectFunctionCall1(
                    numeric_out,
                    PointerGetDatum((*scalarVal).val.numeric),
                )),
            );
        }
        jbvBool => {
            if (*scalarVal).val.boolean {
                appendBinaryStringInfo(out, c"true".as_ptr() as *const c_void, 4);
            } else {
                appendBinaryStringInfo(out, c"false".as_ptr() as *const c_void, 5);
            }
        }
        _ => {
            elog!(ERROR, "unknown jsonb scalar type");
        }
    }
}

/*
 * For jsonb we always want the de-escaped value - that's what's in token
 */
unsafe extern "C" fn jsonb_in_scalar(
    pstate: *mut c_void,
    token: *mut c_char,
    tokentype: JsonTokenType,
) -> JsonParseErrorType {
    pg_func!(jsonb_in_scalar);
    let _state: *mut JsonbInState = pstate as *mut JsonbInState;
    let mut v: JsonbValue = zeroed(); /* uninitialized in the C */
    let mut numd: Datum = 0; /* uninitialized in the C */

    match tokentype {
        JSON_TOKEN_STRING => {
            Assert!(!token.is_null());
            v.type_ = jbvString;
            /* strlen's size_t is converted to int */
            v.val.string.len = strlen(token) as c_int;
            /* and the int back to checkStringLen's size_t */
            if !checkStringLen(v.val.string.len as usize, (*_state).escontext) {
                return JSON_SEM_ACTION_FAILED;
            }
            v.val.string.val = token;
        }
        JSON_TOKEN_NUMBER => {
            /*
             * No need to check size of numeric values, because maximum
             * numeric size is well below the JsonbValue restriction
             */
            Assert!(!token.is_null());
            v.type_ = jbvNumeric;
            if !DirectInputFunctionCallSafe(
                Some(numeric_in),
                token,
                InvalidOid,
                -1,
                (*_state).escontext,
                &raw mut numd,
            ) {
                return JSON_SEM_ACTION_FAILED;
            }
            v.val.numeric = DatumGetNumeric(numd);
        }
        JSON_TOKEN_TRUE => {
            v.type_ = jbvBool;
            v.val.boolean = true;
        }
        JSON_TOKEN_FALSE => {
            v.type_ = jbvBool;
            v.val.boolean = false;
        }
        JSON_TOKEN_NULL => {
            v.type_ = jbvNull;
        }
        _ => {
            /* should not be possible */
            elog!(ERROR, "invalid json token type");
        }
    }

    if (*_state).parseState.is_null() {
        /* single scalar */
        let mut va: JsonbValue = zeroed(); /* uninitialized in the C */

        va.type_ = jbvArray;
        va.val.array.rawScalar = true;
        va.val.array.nElems = 1;

        pushJsonbValue(_state, WJB_BEGIN_ARRAY, &raw mut va);
        pushJsonbValue(_state, WJB_ELEM, &raw mut v);
        pushJsonbValue(_state, WJB_END_ARRAY, null_mut());
    } else {
        let o: *mut JsonbValue = &raw mut (*(*_state).parseState).contVal;

        match (*o).type_ {
            jbvArray => {
                pushJsonbValue(_state, WJB_ELEM, &raw mut v);
            }
            jbvObject => {
                pushJsonbValue(_state, WJB_VALUE, &raw mut v);
            }
            _ => {
                elog!(ERROR, "unexpected parent of nested structure");
            }
        }
    }

    JSON_SUCCESS
}

/*
 * JsonbToCString
 *	   Converts jsonb value to a C-string.
 *
 * If 'out' argument is non-null, the resulting C-string is stored inside the
 * StringBuffer.  The resulting string is always returned.
 *
 * A typical case for passing the StringInfo in rather than NULL is where the
 * caller wants access to the len attribute without having to call strlen, e.g.
 * if they are converting it to a text* object.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsonbToCString(
    out: StringInfo,
    in_: *mut JsonbContainer,
    estimated_len: c_int,
) -> *mut c_char {
    JsonbToCStringWorker(out, in_, estimated_len, false)
}

/*
 * same thing but with indentation turned on
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsonbToCStringIndent(
    out: StringInfo,
    in_: *mut JsonbContainer,
    estimated_len: c_int,
) -> *mut c_char {
    JsonbToCStringWorker(out, in_, estimated_len, true)
}

/*
 * common worker for above two functions
 */
unsafe fn JsonbToCStringWorker(
    mut out: StringInfo,
    in_: *mut JsonbContainer,
    estimated_len: c_int,
    indent: bool,
) -> *mut c_char {
    pg_func!(JsonbToCStringWorker);
    let mut first: bool = true;
    let mut it: *mut JsonbIterator;
    let mut v = MaybeUninit::<JsonbValue>::uninit();
    let mut type_: JsonbIteratorToken = WJB_DONE;
    let mut level: c_int = 0;
    let mut redo_switch: bool = false;

    /* If we are indenting, don't add a space after a comma */
    let ispaces: c_int = if indent { 1 } else { 2 };

    /*
     * Don't indent the very first item. This gets set to the indent flag at
     * the bottom of the loop.
     */
    let mut use_indent: bool = false;
    let mut raw_scalar: bool = false;
    let mut last_was_key: bool = false;

    if out.is_null() {
        out = makeStringInfo();
    }

    enlargeStringInfo(
        out,
        if estimated_len >= 0 {
            estimated_len
        } else {
            64
        },
    );

    it = JsonbIteratorInit(in_);

    /*
     * while (redo_switch ||
     *        ((type = JsonbIteratorNext(&it, &v, false)) != WJB_DONE))
     */
    loop {
        if !redo_switch {
            type_ = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), false);
            if type_ == WJB_DONE {
                break;
            }
        }
        redo_switch = false;
        match type_ {
            WJB_BEGIN_ARRAY => {
                if !first {
                    append_short(out, c", ".as_ptr(), ispaces);
                }

                if !(*v.as_ptr()).val.array.rawScalar {
                    add_indent(out, use_indent && !last_was_key, level);
                    appendStringInfoCharMacro(out, b'[' as c_char);
                } else {
                    raw_scalar = true;
                }

                first = true;
                level += 1;
            }
            WJB_BEGIN_OBJECT => {
                if !first {
                    append_short(out, c", ".as_ptr(), ispaces);
                }

                add_indent(out, use_indent && !last_was_key, level);
                appendStringInfoCharMacro(out, b'{' as c_char);

                first = true;
                level += 1;
            }
            WJB_KEY => {
                if !first {
                    append_short(out, c", ".as_ptr(), ispaces);
                }
                first = true;

                add_indent(out, use_indent, level);

                /* json rules guarantee this is a string */
                jsonb_put_escaped_value(out, v.as_mut_ptr());
                append_short(out, c": ".as_ptr(), 2);

                type_ = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), false);
                if type_ == WJB_VALUE {
                    first = false;
                    jsonb_put_escaped_value(out, v.as_mut_ptr());
                } else {
                    Assert!(type_ == WJB_BEGIN_OBJECT || type_ == WJB_BEGIN_ARRAY);

                    /*
                     * We need to rerun the current switch() since we need to
                     * output the object which we just got from the iterator
                     * before calling the iterator again.
                     */
                    redo_switch = true;
                }
            }
            WJB_ELEM => {
                if !first {
                    append_short(out, c", ".as_ptr(), ispaces);
                }
                first = false;

                if !raw_scalar {
                    add_indent(out, use_indent, level);
                }
                jsonb_put_escaped_value(out, v.as_mut_ptr());
            }
            WJB_END_ARRAY => {
                level -= 1;
                if !raw_scalar {
                    add_indent(out, use_indent, level);
                    appendStringInfoCharMacro(out, b']' as c_char);
                }
                first = false;
            }
            WJB_END_OBJECT => {
                level -= 1;
                add_indent(out, use_indent, level);
                appendStringInfoCharMacro(out, b'}' as c_char);
                first = false;
            }
            _ => {
                elog!(ERROR, "unknown jsonb iterator token type");
            }
        }
        use_indent = indent;
        last_was_key = redo_switch;
    }

    Assert!(level == 0);

    (*out).data
}

/*
 * PERF: JsonbToCStringWorker's separators (", ", ",", ": ") go through
 * appendBinaryStringInfo in 19.0: a call, an enlargeStringInfo call and a
 * memcpy for one or two bytes.  When the buffer already has room for them
 * and the trailing NUL, copy them in place, as appendBinaryStringInfo does
 * after its enlargeStringInfo; otherwise call it.  Same bytes, same length.
 */
#[inline(always)]
unsafe fn append_short(out: StringInfo, s: *const c_char, n: c_int) {
    if (*out).len + n < (*out).maxlen {
        let dst = (*out).data.offset((*out).len as isize);
        let mut i: c_int = 0;

        while i < n {
            *dst.offset(i as isize) = *s.offset(i as isize);
            i += 1;
        }
        (*out).len += n;
        *(*out).data.offset((*out).len as isize) = b'\0' as c_char;
    } else {
        appendBinaryStringInfo(out, s as *const c_void, n);
    }
}

unsafe fn add_indent(out: StringInfo, indent: bool, level: c_int) {
    if indent {
        appendStringInfoCharMacro(out, b'\n' as c_char);
        appendStringInfoSpaces(out, level * 4);
    }
}

/*
 * Turn a Datum into jsonb, adding it to the result JsonbInState.
 *
 * tcategory and outfuncoid are from a previous call to json_categorize_type,
 * except that if is_null is true then they can be invalid.
 *
 * If key_scalar is true, the value is stored as a key, so insist
 * it's of an acceptable type, and force it to be a jbvString.
 *
 * Note: currently, we assume that result->escontext is NULL and errors
 * will be thrown.
 */
unsafe fn datum_to_jsonb_internal(
    mut val: Datum,
    is_null: bool,
    result: *mut JsonbInState,
    tcategory: JsonTypeCategory,
    outfuncoid: Oid,
    key_scalar: bool,
) {
    pg_func!(datum_to_jsonb_internal);
    let mut outputstr: *mut c_char;
    let numeric_val: Numeric;
    let numeric_to_string: bool;
    let mut jb: JsonbValue = zeroed(); /* uninitialized in the C */
    let mut scalar_jsonb: bool = false;
    let aclresult: AclResult;

    check_stack_depth();

    /* Convert val to a JsonbValue in jb (in most cases) */
    if is_null {
        Assert!(!key_scalar);
        jb.type_ = jbvNull;
    } else if key_scalar
        && (tcategory == JSONTYPE_ARRAY
            || tcategory == JSONTYPE_COMPOSITE
            || tcategory == JSONTYPE_JSON
            || tcategory == JSONTYPE_JSONB
            || tcategory == JSONTYPE_CAST)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("key value must be scalar, not array, composite, or json")
        );
    } else {
        match tcategory {
            JSONTYPE_ARRAY => {
                array_to_jsonb_internal(val, result);
            }
            JSONTYPE_COMPOSITE => {
                composite_to_jsonb(val, result);
            }
            JSONTYPE_BOOL => {
                if key_scalar {
                    outputstr = if DatumGetBool(val) {
                        c"true".as_ptr()
                    } else {
                        c"false".as_ptr()
                    } as *mut c_char;
                    jb.type_ = jbvString;
                    /* strlen's size_t is converted to int */
                    jb.val.string.len = strlen(outputstr) as c_int;
                    jb.val.string.val = outputstr;
                } else {
                    jb.type_ = jbvBool;
                    jb.val.boolean = DatumGetBool(val);
                }
            }
            JSONTYPE_NUMERIC => {
                if key_scalar {
                    /* always stringify keys */
                    numeric_to_string = true;
                    numeric_val = null_mut(); /* pacify stupider compilers */
                } else {
                    let numd: Datum;

                    /* the case labels are int constants converted to Oid */
                    match outfuncoid {
                        f if f == F_NUMERIC_OUT as Oid => {
                            numeric_val = DatumGetNumeric(val);
                        }
                        f if f == F_INT2OUT as Oid => {
                            numeric_val = int64_to_numeric(DatumGetInt16(val) as int64);
                        }
                        f if f == F_INT4OUT as Oid => {
                            numeric_val = int64_to_numeric(DatumGetInt32(val) as int64);
                        }
                        f if f == F_INT8OUT as Oid => {
                            numeric_val = int64_to_numeric(DatumGetInt64(val));
                        }
                        /*
                         * #ifdef NOT_USED
                         *
                         * Ideally we'd short-circuit these two cases
                         * using float[48]_numeric.  However, those
                         * functions are currently slower than the generic
                         * coerce-via-I/O approach.  And they may round
                         * off differently.  Until/unless that gets fixed,
                         * continue to use coerce-via-I/O for floats.
                         *
                         * case F_FLOAT4OUT:
                         *     numd = DirectFunctionCall1(float4_numeric, val);
                         *     numeric_val = DatumGetNumeric(numd);
                         *     break;
                         * case F_FLOAT8OUT:
                         *     numd = DirectFunctionCall1(float8_numeric, val);
                         *     numeric_val = DatumGetNumeric(numd);
                         *     break;
                         * #endif
                         */
                        _ => {
                            outputstr = OidOutputFunctionCall(outfuncoid, val);
                            numd = DirectFunctionCall3(
                                numeric_in,
                                CStringGetDatum(outputstr),
                                ObjectIdGetDatum(InvalidOid),
                                Int32GetDatum(-1),
                            );
                            numeric_val = DatumGetNumeric(numd);
                        }
                    }
                    /* Must convert to string if it's Inf or NaN */
                    numeric_to_string = numeric_is_inf(numeric_val) || numeric_is_nan(numeric_val);
                }
                if numeric_to_string {
                    outputstr = OidOutputFunctionCall(outfuncoid, val);
                    jb.type_ = jbvString;
                    /* strlen's size_t is converted to int */
                    jb.val.string.len = strlen(outputstr) as c_int;
                    jb.val.string.val = outputstr;
                } else {
                    jb.type_ = jbvNumeric;
                    jb.val.numeric = numeric_val;
                }
            }
            JSONTYPE_DATE => {
                jb.type_ = jbvString;
                jb.val.string.val = JsonEncodeDateTime(null_mut(), val, DATEOID as Oid, null_mut());
                /* strlen's size_t is converted to int */
                jb.val.string.len = strlen(jb.val.string.val) as c_int;
            }
            JSONTYPE_TIMESTAMP => {
                jb.type_ = jbvString;
                jb.val.string.val =
                    JsonEncodeDateTime(null_mut(), val, TIMESTAMPOID as Oid, null_mut());
                /* strlen's size_t is converted to int */
                jb.val.string.len = strlen(jb.val.string.val) as c_int;
            }
            JSONTYPE_TIMESTAMPTZ => {
                jb.type_ = jbvString;
                jb.val.string.val =
                    JsonEncodeDateTime(null_mut(), val, TIMESTAMPTZOID as Oid, null_mut());
                /* strlen's size_t is converted to int */
                jb.val.string.len = strlen(jb.val.string.val) as c_int;
            }
            /* JSONTYPE_CAST falls through to JSONTYPE_JSON: an or-pattern */
            JSONTYPE_CAST | JSONTYPE_JSON => {
                if tcategory == JSONTYPE_CAST {
                    /* cast to JSON, and then process as JSON */
                    aclresult = object_aclcheck(
                        ProcedureRelationId as Oid,
                        outfuncoid,
                        GetUserId(),
                        ACL_EXECUTE as AclMode,
                    );
                    if aclresult != ACLCHECK_OK {
                        aclcheck_error(aclresult, OBJECT_FUNCTION, get_func_name(outfuncoid));
                    }
                    InvokeFunctionExecuteHook(outfuncoid);
                    val = OidFunctionCall1(outfuncoid, val);
                    /* pg_fallthrough; */
                }
                {
                    /* parse the json right into the existing result object */
                    let mut lex = MaybeUninit::<JsonLexContext>::uninit();
                    let mut sem = MaybeUninit::<JsonSemAction>::uninit();
                    let json: *mut text = DatumGetTextPP(val);

                    makeJsonLexContext(lex.as_mut_ptr(), json, true);

                    memset(
                        sem.as_mut_ptr() as *mut c_void,
                        0,
                        size_of::<JsonSemAction>(),
                    );

                    (*sem.as_mut_ptr()).semstate = result as *mut c_void;

                    (*sem.as_mut_ptr()).object_start = Some(jsonb_in_object_start);
                    (*sem.as_mut_ptr()).array_start = Some(jsonb_in_array_start);
                    (*sem.as_mut_ptr()).object_end = Some(jsonb_in_object_end);
                    (*sem.as_mut_ptr()).array_end = Some(jsonb_in_array_end);
                    (*sem.as_mut_ptr()).scalar = Some(jsonb_in_scalar);
                    (*sem.as_mut_ptr()).object_field_start = Some(jsonb_in_object_field_start);

                    pg_parse_json_or_ereport(lex.as_mut_ptr(), sem.as_ptr());
                    freeJsonLexContext(lex.as_mut_ptr());
                }
            }
            JSONTYPE_JSONB => {
                let jsonb: *mut Jsonb = DatumGetJsonbP(val);
                let mut it: *mut JsonbIterator;

                it = JsonbIteratorInit(&raw mut (*jsonb).root);

                if JB_ROOT_IS_SCALAR(jsonb) {
                    let _ = JsonbIteratorNext(&raw mut it, &raw mut jb, true);
                    Assert!(jb.type_ == jbvArray);
                    let _ = JsonbIteratorNext(&raw mut it, &raw mut jb, true);
                    scalar_jsonb = true;
                } else {
                    let mut type_: JsonbIteratorToken;

                    loop {
                        type_ = JsonbIteratorNext(&raw mut it, &raw mut jb, false);
                        if type_ == WJB_DONE {
                            break;
                        }
                        if type_ == WJB_END_ARRAY
                            || type_ == WJB_END_OBJECT
                            || type_ == WJB_BEGIN_ARRAY
                            || type_ == WJB_BEGIN_OBJECT
                        {
                            pushJsonbValue(result, type_, null_mut());
                        } else {
                            pushJsonbValue(result, type_, &raw mut jb);
                        }
                    }
                }
            }
            _ => {
                /* special-case text types to save useless palloc/memcpy ops */
                if outfuncoid == F_TEXTOUT as Oid
                    || outfuncoid == F_VARCHAROUT as Oid
                    || outfuncoid == F_BPCHAROUT as Oid
                {
                    let txt: *mut text = DatumGetTextPP(val);

                    /* VARSIZE_ANY_EXHDR is converted to int */
                    jb.val.string.len = VARSIZE_ANY_EXHDR(txt) as c_int;
                    jb.val.string.val = VARDATA_ANY(txt);
                } else {
                    outputstr = OidOutputFunctionCall(outfuncoid, val);
                    /* strlen's size_t is converted to int */
                    jb.val.string.len = strlen(outputstr) as c_int;
                    jb.val.string.val = outputstr;
                }
                jb.type_ = jbvString;
                /* the int is converted to checkStringLen's size_t */
                let _ = checkStringLen(jb.val.string.len as usize, null_mut());
            }
        }
    }

    /* Now insert jb into result, unless we did it recursively */
    if !is_null && !scalar_jsonb && tcategory >= JSONTYPE_JSON && tcategory <= JSONTYPE_CAST {
        /* work has been done recursively */
        return;
    } else if (*result).parseState.is_null() {
        /* single root scalar */
        let mut va: JsonbValue = zeroed(); /* uninitialized in the C */

        va.type_ = jbvArray;
        va.val.array.rawScalar = true;
        va.val.array.nElems = 1;

        pushJsonbValue(result, WJB_BEGIN_ARRAY, &raw mut va);
        pushJsonbValue(result, WJB_ELEM, &raw mut jb);
        pushJsonbValue(result, WJB_END_ARRAY, null_mut());
    } else {
        let o: *mut JsonbValue = &raw mut (*(*result).parseState).contVal;

        match (*o).type_ {
            jbvArray => {
                pushJsonbValue(result, WJB_ELEM, &raw mut jb);
            }
            jbvObject => {
                pushJsonbValue(
                    result,
                    if key_scalar { WJB_KEY } else { WJB_VALUE },
                    &raw mut jb,
                );
            }
            _ => {
                elog!(ERROR, "unexpected parent of nested structure");
            }
        }
    }
}

/*
 * Process a single dimension of an array.
 * If it's the innermost dimension, output the values, otherwise call
 * ourselves recursively to process the next dimension.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn array_dim_to_jsonb(
    result: *mut JsonbInState,
    dim: c_int,
    ndims: c_int,
    dims: *mut c_int,
    vals: *const Datum,
    nulls: *const bool,
    valcount: *mut c_int,
    tcategory: JsonTypeCategory,
    outfuncoid: Oid,
) {
    let mut i: c_int;

    Assert!(dim < ndims);

    pushJsonbValue(result, WJB_BEGIN_ARRAY, null_mut());

    i = 1;
    while i <= *dims.offset(dim as isize) {
        if dim + 1 == ndims {
            datum_to_jsonb_internal(
                *vals.offset(*valcount as isize),
                *nulls.offset(*valcount as isize),
                result,
                tcategory,
                outfuncoid,
                false,
            );
            *valcount += 1;
        } else {
            array_dim_to_jsonb(
                result,
                dim + 1,
                ndims,
                dims,
                vals,
                nulls,
                valcount,
                tcategory,
                outfuncoid,
            );
        }
        i += 1;
    }

    pushJsonbValue(result, WJB_END_ARRAY, null_mut());
}

/*
 * Turn an array into JSON.
 */
unsafe fn array_to_jsonb_internal(array: Datum, result: *mut JsonbInState) {
    let v: *mut ArrayType = DatumGetArrayTypeP(array);
    let element_type: Oid = ARR_ELEMTYPE(v);
    let dim: *mut c_int;
    let ndim: c_int;
    let mut nitems: c_int;
    let mut count: c_int = 0;
    let mut elements: *mut Datum = null_mut();
    let mut nulls: *mut bool = null_mut();
    let mut typlen: int16 = 0;
    let mut typbyval: bool = false;
    let mut typalign: c_char = 0;
    let mut tcategory: JsonTypeCategory = 0;
    let mut outfuncoid: Oid = 0;

    ndim = ARR_NDIM(v);
    dim = ARR_DIMS(v);
    nitems = ArrayGetNItems(ndim, dim);

    if nitems <= 0 {
        pushJsonbValue(result, WJB_BEGIN_ARRAY, null_mut());
        pushJsonbValue(result, WJB_END_ARRAY, null_mut());
        return;
    }

    get_typlenbyvalalign(
        element_type,
        &raw mut typlen,
        &raw mut typbyval,
        &raw mut typalign,
    );

    json_categorize_type(element_type, true, &raw mut tcategory, &raw mut outfuncoid);

    deconstruct_array(
        v,
        element_type,
        typlen as c_int,
        typbyval,
        typalign,
        &raw mut elements,
        &raw mut nulls,
        &raw mut nitems,
    );

    array_dim_to_jsonb(
        result,
        0,
        ndim,
        dim,
        elements,
        nulls,
        &raw mut count,
        tcategory,
        outfuncoid,
    );

    pfree(elements as *mut c_void);
    pfree(nulls as *mut c_void);
}

/*
 * Turn a composite / record into JSON.
 */
unsafe fn composite_to_jsonb(composite: Datum, result: *mut JsonbInState) {
    let td: HeapTupleHeader;
    let tupType: Oid;
    let tupTypmod: int32;
    let tupdesc: TupleDesc;
    let mut tmptup = MaybeUninit::<HeapTupleData>::uninit();
    let tuple: HeapTuple;
    let mut i: c_int;

    td = DatumGetHeapTupleHeader(composite);

    /* Extract rowtype info and find a tupdesc */
    tupType = HeapTupleHeaderGetTypeId(td);
    tupTypmod = HeapTupleHeaderGetTypMod(td);
    tupdesc = lookup_rowtype_tupdesc(tupType, tupTypmod);

    /* Build a temporary HeapTuple control structure */
    (*tmptup.as_mut_ptr()).t_len = HeapTupleHeaderGetDatumLength(td);
    (*tmptup.as_mut_ptr()).t_data = td;
    tuple = tmptup.as_mut_ptr();

    pushJsonbValue(result, WJB_BEGIN_OBJECT, null_mut());

    i = 0;
    while i < (*tupdesc).natts {
        let val: Datum;
        let mut isnull: bool = false;
        let attname: *mut c_char;
        let mut tcategory: JsonTypeCategory = 0;
        let mut outfuncoid: Oid = 0;
        let mut v: JsonbValue = zeroed(); /* uninitialized in the C */
        let att: Form_pg_attribute = TupleDescAttr(tupdesc, i);

        if (*att).attisdropped {
            i += 1;
            continue;
        }

        attname = NameStr(&raw const (*att).attname);

        v.type_ = jbvString;
        /* don't need checkStringLen here - can't exceed maximum name length */
        /* strlen's size_t is converted to int */
        v.val.string.len = strlen(attname) as c_int;
        v.val.string.val = attname;

        pushJsonbValue(result, WJB_KEY, &raw mut v);

        val = heap_getattr(tuple, i + 1, tupdesc, &raw mut isnull);

        if isnull {
            tcategory = JSONTYPE_NULL;
            outfuncoid = InvalidOid;
        } else {
            json_categorize_type(
                (*att).atttypid,
                true,
                &raw mut tcategory,
                &raw mut outfuncoid,
            );
        }

        datum_to_jsonb_internal(val, isnull, result, tcategory, outfuncoid, false);
        i += 1;
    }

    pushJsonbValue(result, WJB_END_OBJECT, null_mut());
    ReleaseTupleDesc(tupdesc);
}

/*
 * Append JSON text for "val" to "result".
 *
 * This is just a thin wrapper around datum_to_jsonb.  If the same type will be
 * printed many times, avoid using this; better to do the json_categorize_type
 * lookups only once.
 */

unsafe fn add_jsonb(
    val: Datum,
    is_null: bool,
    result: *mut JsonbInState,
    val_type: Oid,
    key_scalar: bool,
) {
    pg_func!(add_jsonb);
    let mut tcategory: JsonTypeCategory = 0;
    let mut outfuncoid: Oid = 0;

    if val_type == InvalidOid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("could not determine input data type")
        );
    }

    if is_null {
        tcategory = JSONTYPE_NULL;
        outfuncoid = InvalidOid;
    } else {
        json_categorize_type(val_type, true, &raw mut tcategory, &raw mut outfuncoid);
    }

    datum_to_jsonb_internal(val, is_null, result, tcategory, outfuncoid, key_scalar);
}

/*
 * Is the given type immutable when coming out of a JSONB context?
 *
 * At present, datetimes are all considered mutable, because they
 * depend on timezone.  XXX we should also drill down into objects and
 * arrays, but do not.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_jsonb_is_immutable(typoid: Oid) -> bool {
    let mut tcategory: JsonTypeCategory = 0;
    let mut outfuncoid: Oid = 0;

    json_categorize_type(typoid, true, &raw mut tcategory, &raw mut outfuncoid);

    match tcategory {
        JSONTYPE_NULL | JSONTYPE_BOOL | JSONTYPE_JSON | JSONTYPE_JSONB => {
            return true;
        }

        JSONTYPE_DATE | JSONTYPE_TIMESTAMP | JSONTYPE_TIMESTAMPTZ => {
            return false;
        }

        JSONTYPE_ARRAY => {
            return false; /* TODO recurse into elements */
        }

        JSONTYPE_COMPOSITE => {
            return false; /* TODO recurse into fields */
        }

        JSONTYPE_NUMERIC | JSONTYPE_CAST | JSONTYPE_OTHER => {
            /* func_volatile's char is promoted to int, as is 'i' */
            return func_volatile(outfuncoid) as c_int == PROVOLATILE_IMMUTABLE as c_int;
        }

        _ => {}
    }

    false /* not reached */
}

/*
 * SQL function to_jsonb(anyvalue)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_jsonb(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(to_jsonb);
    let val: Datum = PG_GETARG_DATUM(fcinfo, 0);
    let val_type: Oid = get_fn_expr_argtype((*fcinfo).flinfo, 0);
    let mut tcategory: JsonTypeCategory = 0;
    let mut outfuncoid: Oid = 0;

    if val_type == InvalidOid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("could not determine input data type")
        );
    }

    json_categorize_type(val_type, true, &raw mut tcategory, &raw mut outfuncoid);

    datum_to_jsonb(val, tcategory, outfuncoid)
}

/*
 * Turn a Datum into jsonb.
 *
 * tcategory and outfuncoid are from a previous call to json_categorize_type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn datum_to_jsonb(
    val: Datum,
    tcategory: JsonTypeCategory,
    outfuncoid: Oid,
) -> Datum {
    let mut result = MaybeUninit::<JsonbInState>::uninit();

    memset(
        result.as_mut_ptr() as *mut c_void,
        0,
        size_of::<JsonbInState>(),
    );

    datum_to_jsonb_internal(
        val,
        false,
        result.as_mut_ptr(),
        tcategory,
        outfuncoid,
        false,
    );

    JsonbPGetDatum(JsonbValueToJsonb((*result.as_ptr()).result))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_build_object_worker(
    nargs: c_int,
    args: *const Datum,
    nulls: *const bool,
    types: *const Oid,
    absent_on_null: bool,
    unique_keys: bool,
) -> Datum {
    pg_func!(jsonb_build_object_worker);
    let mut i: c_int;
    let mut result = MaybeUninit::<JsonbInState>::uninit();

    if nargs % 2 != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("argument list must have even number of elements"),
            /* translator: %s is a SQL function name */
            errhint!(
                "The arguments of %s must consist of alternating keys and values.",
                c"jsonb_build_object()".as_ptr()
            )
        );
    }

    memset(
        result.as_mut_ptr() as *mut c_void,
        0,
        size_of::<JsonbInState>(),
    );

    pushJsonbValue(result.as_mut_ptr(), WJB_BEGIN_OBJECT, null_mut());
    (*(*result.as_ptr()).parseState).unique_keys = unique_keys;
    (*(*result.as_ptr()).parseState).skip_nulls = absent_on_null;

    i = 0;
    while i < nargs {
        /* process key */
        let skip: bool;

        if *nulls.offset(i as isize) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("argument %d: key must not be null", i + 1)
            );
        }

        /* skip null values if absent_on_null */
        skip = absent_on_null && *nulls.offset((i + 1) as isize);

        /* we need to save skipped keys for the key uniqueness check */
        if skip && !unique_keys {
            i += 2;
            continue;
        }

        add_jsonb(
            *args.offset(i as isize),
            false,
            result.as_mut_ptr(),
            *types.offset(i as isize),
            true,
        );

        /* process value */
        add_jsonb(
            *args.offset((i + 1) as isize),
            *nulls.offset((i + 1) as isize),
            result.as_mut_ptr(),
            *types.offset((i + 1) as isize),
            false,
        );
        i += 2;
    }

    pushJsonbValue(result.as_mut_ptr(), WJB_END_OBJECT, null_mut());

    JsonbPGetDatum(JsonbValueToJsonb((*result.as_ptr()).result))
}

/*
 * SQL function jsonb_build_object(variadic "any")
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_build_object(fcinfo: FunctionCallInfo) -> Datum {
    let mut args: *mut Datum = null_mut();
    let mut nulls: *mut bool = null_mut();
    let mut types: *mut Oid = null_mut();

    /* build argument values to build the object */
    let nargs: c_int = extract_variadic_args(
        fcinfo,
        0,
        true,
        &raw mut args,
        &raw mut types,
        &raw mut nulls,
    );

    if nargs < 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    jsonb_build_object_worker(nargs, args, nulls, types, false, false)
}

/*
 * degenerate case of jsonb_build_object where it gets 0 arguments.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_build_object_noargs(fcinfo: FunctionCallInfo) -> Datum {
    let _ = fcinfo;
    let mut result = MaybeUninit::<JsonbInState>::uninit();

    memset(
        result.as_mut_ptr() as *mut c_void,
        0,
        size_of::<JsonbInState>(),
    );

    pushJsonbValue(result.as_mut_ptr(), WJB_BEGIN_OBJECT, null_mut());
    pushJsonbValue(result.as_mut_ptr(), WJB_END_OBJECT, null_mut());

    PointerGetDatum(JsonbValueToJsonb((*result.as_ptr()).result))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_build_array_worker(
    nargs: c_int,
    args: *const Datum,
    nulls: *const bool,
    types: *const Oid,
    absent_on_null: bool,
) -> Datum {
    let mut i: c_int;
    let mut result = MaybeUninit::<JsonbInState>::uninit();

    memset(
        result.as_mut_ptr() as *mut c_void,
        0,
        size_of::<JsonbInState>(),
    );

    pushJsonbValue(result.as_mut_ptr(), WJB_BEGIN_ARRAY, null_mut());

    i = 0;
    while i < nargs {
        if absent_on_null && *nulls.offset(i as isize) {
            i += 1;
            continue;
        }

        add_jsonb(
            *args.offset(i as isize),
            *nulls.offset(i as isize),
            result.as_mut_ptr(),
            *types.offset(i as isize),
            false,
        );
        i += 1;
    }

    pushJsonbValue(result.as_mut_ptr(), WJB_END_ARRAY, null_mut());

    JsonbPGetDatum(JsonbValueToJsonb((*result.as_ptr()).result))
}

/*
 * SQL function jsonb_build_array(variadic "any")
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_build_array(fcinfo: FunctionCallInfo) -> Datum {
    let mut args: *mut Datum = null_mut();
    let mut nulls: *mut bool = null_mut();
    let mut types: *mut Oid = null_mut();

    /* build argument values to build the object */
    let nargs: c_int = extract_variadic_args(
        fcinfo,
        0,
        true,
        &raw mut args,
        &raw mut types,
        &raw mut nulls,
    );

    if nargs < 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    jsonb_build_array_worker(nargs, args, nulls, types, false)
}

/*
 * degenerate case of jsonb_build_array where it gets 0 arguments.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_build_array_noargs(fcinfo: FunctionCallInfo) -> Datum {
    let _ = fcinfo;
    let mut result = MaybeUninit::<JsonbInState>::uninit();

    memset(
        result.as_mut_ptr() as *mut c_void,
        0,
        size_of::<JsonbInState>(),
    );

    pushJsonbValue(result.as_mut_ptr(), WJB_BEGIN_ARRAY, null_mut());
    pushJsonbValue(result.as_mut_ptr(), WJB_END_ARRAY, null_mut());

    PointerGetDatum(JsonbValueToJsonb((*result.as_ptr()).result))
}

/*
 * SQL function jsonb_object(text[])
 *
 * take a one or two dimensional array of text as name value pairs
 * for a jsonb object.
 *
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_object(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(jsonb_object);
    let in_array: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let ndims: c_int = ARR_NDIM(in_array);
    let mut in_datums: *mut Datum = null_mut();
    let mut in_nulls: *mut bool = null_mut();
    let mut in_count: c_int = 0;
    let count: c_int;
    let mut i: c_int;
    let mut result = MaybeUninit::<JsonbInState>::uninit();

    memset(
        result.as_mut_ptr() as *mut c_void,
        0,
        size_of::<JsonbInState>(),
    );

    pushJsonbValue(result.as_mut_ptr(), WJB_BEGIN_OBJECT, null_mut());

    /* "goto close_object" leaves this block */
    'close_object: {
        match ndims {
            0 => {
                break 'close_object;
            }

            1 => {
                if (*ARR_DIMS(in_array).offset(0)) % 2 != 0 {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                        errmsg!("array must have even number of elements")
                    );
                }
            }

            2 => {
                if (*ARR_DIMS(in_array).offset(1)) != 2 {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                        errmsg!("array must have two columns")
                    );
                }
            }

            _ => {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                    errmsg!("wrong number of array subscripts")
                );
            }
        }

        deconstruct_array_builtin(
            in_array,
            TEXTOID as Oid,
            &raw mut in_datums,
            &raw mut in_nulls,
            &raw mut in_count,
        );

        count = in_count / 2;

        i = 0;
        while i < count {
            let mut v: JsonbValue = zeroed(); /* uninitialized in the C */
            let mut str: *mut c_char;
            let mut len: c_int;

            if *in_nulls.offset((i * 2) as isize) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                    errmsg!("null value not allowed for object key")
                );
            }

            str = TextDatumGetCString(*in_datums.offset((i * 2) as isize));
            /* strlen's size_t is converted to int */
            len = strlen(str) as c_int;

            v.type_ = jbvString;

            v.val.string.len = len;
            v.val.string.val = str;

            pushJsonbValue(result.as_mut_ptr(), WJB_KEY, &raw mut v);

            if *in_nulls.offset((i * 2 + 1) as isize) {
                v.type_ = jbvNull;
            } else {
                str = TextDatumGetCString(*in_datums.offset((i * 2 + 1) as isize));
                /* strlen's size_t is converted to int */
                len = strlen(str) as c_int;

                v.type_ = jbvString;

                v.val.string.len = len;
                v.val.string.val = str;
            }

            pushJsonbValue(result.as_mut_ptr(), WJB_VALUE, &raw mut v);
            i += 1;
        }

        pfree(in_datums as *mut c_void);
        pfree(in_nulls as *mut c_void);
    }

    /* close_object: */
    pushJsonbValue(result.as_mut_ptr(), WJB_END_OBJECT, null_mut());

    PointerGetDatum(JsonbValueToJsonb((*result.as_ptr()).result))
}

/*
 * SQL function jsonb_object(text[], text[])
 *
 * take separate name and value arrays of text to construct a jsonb object
 * pairwise.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_object_two_arg(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(jsonb_object_two_arg);
    let key_array: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let val_array: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 1);
    let nkdims: c_int = ARR_NDIM(key_array);
    let nvdims: c_int = ARR_NDIM(val_array);
    let mut key_datums: *mut Datum = null_mut();
    let mut val_datums: *mut Datum = null_mut();
    let mut key_nulls: *mut bool = null_mut();
    let mut val_nulls: *mut bool = null_mut();
    let mut key_count: c_int = 0;
    let mut val_count: c_int = 0;
    let mut i: c_int;
    let mut result = MaybeUninit::<JsonbInState>::uninit();

    memset(
        result.as_mut_ptr() as *mut c_void,
        0,
        size_of::<JsonbInState>(),
    );

    pushJsonbValue(result.as_mut_ptr(), WJB_BEGIN_OBJECT, null_mut());

    if nkdims > 1 || nkdims != nvdims {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
            errmsg!("wrong number of array subscripts")
        );
    }

    /* "goto close_object" leaves this block */
    'close_object: {
        if nkdims == 0 {
            break 'close_object;
        }

        deconstruct_array_builtin(
            key_array,
            TEXTOID as Oid,
            &raw mut key_datums,
            &raw mut key_nulls,
            &raw mut key_count,
        );
        deconstruct_array_builtin(
            val_array,
            TEXTOID as Oid,
            &raw mut val_datums,
            &raw mut val_nulls,
            &raw mut val_count,
        );

        if key_count != val_count {
            ereport!(
                ERROR,
                errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                errmsg!("mismatched array dimensions")
            );
        }

        i = 0;
        while i < key_count {
            let mut v: JsonbValue = zeroed(); /* uninitialized in the C */
            let mut str: *mut c_char;
            let mut len: c_int;

            if *key_nulls.offset(i as isize) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                    errmsg!("null value not allowed for object key")
                );
            }

            str = TextDatumGetCString(*key_datums.offset(i as isize));
            /* strlen's size_t is converted to int */
            len = strlen(str) as c_int;

            v.type_ = jbvString;

            v.val.string.len = len;
            v.val.string.val = str;

            pushJsonbValue(result.as_mut_ptr(), WJB_KEY, &raw mut v);

            if *val_nulls.offset(i as isize) {
                v.type_ = jbvNull;
            } else {
                str = TextDatumGetCString(*val_datums.offset(i as isize));
                /* strlen's size_t is converted to int */
                len = strlen(str) as c_int;

                v.type_ = jbvString;

                v.val.string.len = len;
                v.val.string.val = str;
            }

            pushJsonbValue(result.as_mut_ptr(), WJB_VALUE, &raw mut v);
            i += 1;
        }

        pfree(key_datums as *mut c_void);
        pfree(key_nulls as *mut c_void);
        pfree(val_datums as *mut c_void);
        pfree(val_nulls as *mut c_void);
    }

    /* close_object: */
    pushJsonbValue(result.as_mut_ptr(), WJB_END_OBJECT, null_mut());

    PointerGetDatum(JsonbValueToJsonb((*result.as_ptr()).result))
}

/*
 * Functions for jsonb_agg, jsonb_object_agg, and variants
 */

unsafe fn jsonb_agg_transfn_worker(fcinfo: FunctionCallInfo, absent_on_null: bool) -> Datum {
    pg_func!(jsonb_agg_transfn_worker);
    /* uninitialized in the C; Rust needs a value before &raw mut */
    let mut aggcontext: MemoryContext = null_mut();
    let state: *mut JsonbAggState;
    let val: Datum;
    let result: *mut JsonbInState;

    if AggCheckCallContext(fcinfo, &raw mut aggcontext) == 0 {
        /* cannot be called directly because of internal-type argument */
        elog!(ERROR, "jsonb_agg_transfn called in non-aggregate context");
    }

    /* set up the accumulator on the first go round */

    if PG_ARGISNULL(fcinfo, 0) {
        let arg_type: Oid = get_fn_expr_argtype((*fcinfo).flinfo, 1);

        if arg_type == InvalidOid {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("could not determine input data type")
            );
        }

        state =
            MemoryContextAllocZero(aggcontext, size_of::<JsonbAggState>()) as *mut JsonbAggState;
        result = &raw mut (*state).pstate;
        (*result).outcontext = aggcontext;
        pushJsonbValue(result, WJB_BEGIN_ARRAY, null_mut());

        json_categorize_type(
            arg_type,
            true,
            &raw mut (*state).val_category,
            &raw mut (*state).val_output_func,
        );
    } else {
        state = PG_GETARG_POINTER(fcinfo, 0) as *mut JsonbAggState;
        result = &raw mut (*state).pstate;
    }

    if absent_on_null && PG_ARGISNULL(fcinfo, 1) {
        return PointerGetDatum(state);
    }

    /*
     * We run this code in the normal function context, so that we don't leak
     * any cruft from datatype output functions and such into the aggcontext.
     * But the "result" JsonbValue will be constructed in aggcontext, so that
     * it remains available across calls.
     */
    val = if PG_ARGISNULL(fcinfo, 1) {
        0 as Datum
    } else {
        PG_GETARG_DATUM(fcinfo, 1)
    };

    datum_to_jsonb_internal(
        val,
        PG_ARGISNULL(fcinfo, 1),
        result,
        (*state).val_category,
        (*state).val_output_func,
        false,
    );

    PointerGetDatum(state)
}

/*
 * jsonb_agg aggregate function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_agg_transfn(fcinfo: FunctionCallInfo) -> Datum {
    jsonb_agg_transfn_worker(fcinfo, false)
}

/*
 * jsonb_agg_strict aggregate function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_agg_strict_transfn(fcinfo: FunctionCallInfo) -> Datum {
    jsonb_agg_transfn_worker(fcinfo, true)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_agg_finalfn(fcinfo: FunctionCallInfo) -> Datum {
    let arg: *mut JsonbAggState;
    let mut result: JsonbInState;
    let out: *mut Jsonb;

    /* cannot be called directly because of internal-type argument */
    Assert!(AggCheckCallContext(fcinfo, null_mut()) != 0);

    if PG_ARGISNULL(fcinfo, 0) {
        PG_RETURN_NULL!(fcinfo); /* returns null iff no input values */
    }

    arg = PG_GETARG_POINTER(fcinfo, 0) as *mut JsonbAggState;

    /*
     * The final function can be called more than once, so we must not change
     * the stored JsonbValue data structure.  Fortunately, the WJB_END_ARRAY
     * action will only change fields in the JsonbInState struct itself, so we
     * can simply invoke pushJsonbValue on a local copy of that.
     */
    result = (*arg).pstate;

    pushJsonbValue(&raw mut result, WJB_END_ARRAY, null_mut());

    /* We expect result.parseState == NULL after closing the array */
    Assert!(result.parseState.is_null());

    out = JsonbValueToJsonb(result.result);

    PointerGetDatum(out)
}

unsafe fn jsonb_object_agg_transfn_worker(
    fcinfo: FunctionCallInfo,
    absent_on_null: bool,
    unique_keys: bool,
) -> Datum {
    pg_func!(jsonb_object_agg_transfn_worker);
    /* uninitialized in the C; Rust needs a value before &raw mut */
    let mut aggcontext: MemoryContext = null_mut();
    let state: *mut JsonbAggState;
    let mut val: Datum;
    let result: *mut JsonbInState;
    let skip: bool;

    if AggCheckCallContext(fcinfo, &raw mut aggcontext) == 0 {
        /* cannot be called directly because of internal-type argument */
        elog!(
            ERROR,
            "jsonb_object_agg_transfn called in non-aggregate context"
        );
    }

    /* set up the accumulator on the first go round */

    if PG_ARGISNULL(fcinfo, 0) {
        let mut arg_type: Oid;

        state =
            MemoryContextAllocZero(aggcontext, size_of::<JsonbAggState>()) as *mut JsonbAggState;
        result = &raw mut (*state).pstate;
        (*result).outcontext = aggcontext;
        pushJsonbValue(result, WJB_BEGIN_OBJECT, null_mut());
        (*(*result).parseState).unique_keys = unique_keys;
        (*(*result).parseState).skip_nulls = absent_on_null;

        arg_type = get_fn_expr_argtype((*fcinfo).flinfo, 1);

        if arg_type == InvalidOid {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("could not determine input data type")
            );
        }

        json_categorize_type(
            arg_type,
            true,
            &raw mut (*state).key_category,
            &raw mut (*state).key_output_func,
        );

        arg_type = get_fn_expr_argtype((*fcinfo).flinfo, 2);

        if arg_type == InvalidOid {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("could not determine input data type")
            );
        }

        json_categorize_type(
            arg_type,
            true,
            &raw mut (*state).val_category,
            &raw mut (*state).val_output_func,
        );
    } else {
        state = PG_GETARG_POINTER(fcinfo, 0) as *mut JsonbAggState;
        result = &raw mut (*state).pstate;
    }

    if PG_ARGISNULL(fcinfo, 1) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("field name must not be null")
        );
    }

    /*
     * Skip null values if absent_on_null unless key uniqueness check is
     * needed (because we must save keys in this case).
     */
    skip = absent_on_null && PG_ARGISNULL(fcinfo, 2);

    if skip && !unique_keys {
        return PointerGetDatum(state);
    }

    /*
     * We run this code in the normal function context, so that we don't leak
     * any cruft from datatype output functions and such into the aggcontext.
     * But the "result" JsonbValue will be constructed in aggcontext, so that
     * it remains available across calls.
     */
    val = PG_GETARG_DATUM(fcinfo, 1);

    datum_to_jsonb_internal(
        val,
        false,
        result,
        (*state).key_category,
        (*state).key_output_func,
        true,
    );

    val = if PG_ARGISNULL(fcinfo, 2) {
        0 as Datum
    } else {
        PG_GETARG_DATUM(fcinfo, 2)
    };

    datum_to_jsonb_internal(
        val,
        PG_ARGISNULL(fcinfo, 2),
        result,
        (*state).val_category,
        (*state).val_output_func,
        false,
    );

    PointerGetDatum(state)
}

/*
 * jsonb_object_agg aggregate function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_object_agg_transfn(fcinfo: FunctionCallInfo) -> Datum {
    jsonb_object_agg_transfn_worker(fcinfo, false, false)
}

/*
 * jsonb_object_agg_strict aggregate function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_object_agg_strict_transfn(fcinfo: FunctionCallInfo) -> Datum {
    jsonb_object_agg_transfn_worker(fcinfo, true, false)
}

/*
 * jsonb_object_agg_unique aggregate function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_object_agg_unique_transfn(fcinfo: FunctionCallInfo) -> Datum {
    jsonb_object_agg_transfn_worker(fcinfo, false, true)
}

/*
 * jsonb_object_agg_unique_strict aggregate function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_object_agg_unique_strict_transfn(fcinfo: FunctionCallInfo) -> Datum {
    jsonb_object_agg_transfn_worker(fcinfo, true, true)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_object_agg_finalfn(fcinfo: FunctionCallInfo) -> Datum {
    let arg: *mut JsonbAggState;
    let mut result: JsonbInState;
    let mut copyps = MaybeUninit::<JsonbParseState>::uninit();
    let out: *mut Jsonb;

    /* cannot be called directly because of internal-type argument */
    Assert!(AggCheckCallContext(fcinfo, null_mut()) != 0);

    if PG_ARGISNULL(fcinfo, 0) {
        PG_RETURN_NULL!(fcinfo); /* returns null iff no input values */
    }

    arg = PG_GETARG_POINTER(fcinfo, 0) as *mut JsonbAggState;

    /*
     * The final function can be called more than once, so we must not change
     * the stored JsonbValue data structure.  Fortunately, the WJB_END_OBJECT
     * action will only destructively change fields in the JsonbInState struct
     * itself, so we can simply invoke pushJsonbValue on a local copy of that.
     * Note that this will run uniqueifyJsonbObject each time; that's hard to
     * avoid, since duplicate pairs may have been added since the previous
     * finalization.  uniqueifyJsonbObject can be applied repeatedly (with the
     * same unique_keys/skip_nulls options) without breaking the data
     * structure invariants, except that it removes null values if told to.
     * That's problematic when unique_keys is also set, since that might
     * prevent detection of a later-added key that duplicates an existing one
     * with null value.  Therefore, when both options are set, make a copy of
     * the pairs array and uniqueify that, keeping the original unmodified.
     */
    result = (*arg).pstate;
    if (*result.parseState).unique_keys && (*result.parseState).skip_nulls {
        let oldps: *mut JsonbParseState = result.parseState;
        let npairs: c_int = (*oldps).contVal.val.object.nPairs;

        Assert!((*oldps).next.is_null());
        copyps.write(*oldps);
        /* npairs (int) is converted to size_t */
        (*copyps.as_mut_ptr()).contVal.val.object.pairs = palloc_array::<JsonbPair>(npairs as Size);
        memcpy(
            (*copyps.as_mut_ptr()).contVal.val.object.pairs as *mut c_void,
            (*oldps).contVal.val.object.pairs as *const c_void,
            /* npairs (int) is converted to size_t */
            (npairs as Size).wrapping_mul(size_of::<JsonbPair>()),
        );
        result.parseState = copyps.as_mut_ptr();
    }

    pushJsonbValue(&raw mut result, WJB_END_OBJECT, null_mut());

    /* We expect result.parseState == NULL after closing the object */
    Assert!(result.parseState.is_null());

    out = JsonbValueToJsonb(result.result);

    PointerGetDatum(out)
}

/*
 * Extract scalar value from raw-scalar pseudo-array jsonb.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsonbExtractScalar(
    jbc: *mut JsonbContainer,
    res: *mut JsonbValue,
) -> bool {
    let mut it: *mut JsonbIterator;
    let mut tok: JsonbIteratorToken; /* PG_USED_FOR_ASSERTS_ONLY */
    let mut tmp = MaybeUninit::<JsonbValue>::uninit();

    if !JsonContainerIsArray(jbc) || !JsonContainerIsScalar(jbc) {
        /* inform caller about actual type of container */
        (*res).type_ = if JsonContainerIsArray(jbc) {
            jbvArray
        } else {
            jbvObject
        };
        return false;
    }

    /*
     * A root scalar is stored as an array of one element, so we get the array
     * and then its first (and only) member.
     */
    it = JsonbIteratorInit(jbc);

    tok = JsonbIteratorNext(&raw mut it, tmp.as_mut_ptr(), true);
    Assert!(tok == WJB_BEGIN_ARRAY);
    Assert!((*tmp.as_ptr()).val.array.nElems == 1 && (*tmp.as_ptr()).val.array.rawScalar);

    tok = JsonbIteratorNext(&raw mut it, res, true);
    Assert!(tok == WJB_ELEM);
    Assert!(IsAJsonbScalar(res));

    tok = JsonbIteratorNext(&raw mut it, tmp.as_mut_ptr(), true);
    Assert!(tok == WJB_END_ARRAY);

    tok = JsonbIteratorNext(&raw mut it, tmp.as_mut_ptr(), true);
    Assert!(tok == WJB_DONE);

    true
}

/*
 * Emit correct, translatable cast error message
 */
struct CastMessage {
    type_: jbvType,
    msg: &'static CStr,
}

unsafe fn cannotCastJsonbValue(
    type_: jbvType,
    sqltype: *const c_char,
    escontext: *mut Node,
) -> Datum {
    pg_func!(cannotCastJsonbValue);
    static messages: [CastMessage; 7] = [
        CastMessage {
            type_: jbvNull,
            msg: c"cannot cast jsonb null to type %s", /* gettext_noop */
        },
        CastMessage {
            type_: jbvString,
            msg: c"cannot cast jsonb string to type %s", /* gettext_noop */
        },
        CastMessage {
            type_: jbvNumeric,
            msg: c"cannot cast jsonb numeric to type %s", /* gettext_noop */
        },
        CastMessage {
            type_: jbvBool,
            msg: c"cannot cast jsonb boolean to type %s", /* gettext_noop */
        },
        CastMessage {
            type_: jbvArray,
            msg: c"cannot cast jsonb array to type %s", /* gettext_noop */
        },
        CastMessage {
            type_: jbvObject,
            msg: c"cannot cast jsonb object to type %s", /* gettext_noop */
        },
        CastMessage {
            type_: jbvBinary,
            msg: c"cannot cast jsonb array or object to type %s", /* gettext_noop */
        },
    ];
    let mut i: c_int;

    i = 0;
    while i < messages.len() as c_int {
        if messages[i as usize].type_ == type_ {
            /*
             * The format comes from the table, so errmsg() is called
             * directly: errmsg! takes only a literal.  Every entry has one
             * %s, matching sqltype.
             */
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg(messages[i as usize].msg.as_ptr(), sqltype)
            );
        }
        i += 1;
    }

    /* should be unreachable */
    elog!(ERROR, "unknown jsonb type: %d", type_ as c_int);
    /* return (Datum) 0; not reached */
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_bool(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let mut v: JsonbValue = zeroed(); /* uninitialized in the C */

    if !JsonbExtractScalar(&raw mut (*in_).root, &raw mut v) {
        return cannotCastJsonbValue(v.type_, c"boolean".as_ptr(), (*fcinfo).context);
    }

    if v.type_ == jbvNull {
        PG_FREE_IF_COPY(fcinfo, in_, 0);
        PG_RETURN_NULL!(fcinfo);
    }

    if v.type_ != jbvBool {
        return cannotCastJsonbValue(v.type_, c"boolean".as_ptr(), (*fcinfo).context);
    }

    PG_FREE_IF_COPY(fcinfo, in_, 0);

    BoolGetDatum(v.val.boolean)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_numeric(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let mut v: JsonbValue = zeroed(); /* uninitialized in the C */
    let retValue: Numeric;

    if !JsonbExtractScalar(&raw mut (*in_).root, &raw mut v) {
        return cannotCastJsonbValue(v.type_, c"numeric".as_ptr(), (*fcinfo).context);
    }

    if v.type_ == jbvNull {
        PG_FREE_IF_COPY(fcinfo, in_, 0);
        PG_RETURN_NULL!(fcinfo);
    }

    if v.type_ != jbvNumeric {
        return cannotCastJsonbValue(v.type_, c"numeric".as_ptr(), (*fcinfo).context);
    }

    /*
     * v.val.numeric points into jsonb body, so we need to make a copy to
     * return
     */
    retValue = DatumGetNumericCopy(NumericGetDatum(v.val.numeric));

    PG_FREE_IF_COPY(fcinfo, in_, 0);

    NumericGetDatum(retValue)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_int2(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let mut v: JsonbValue = zeroed(); /* uninitialized in the C */
    let retValue: Datum;

    if !JsonbExtractScalar(&raw mut (*in_).root, &raw mut v) {
        return cannotCastJsonbValue(v.type_, c"smallint".as_ptr(), (*fcinfo).context);
    }

    if v.type_ == jbvNull {
        PG_FREE_IF_COPY(fcinfo, in_, 0);
        PG_RETURN_NULL!(fcinfo);
    }

    if v.type_ != jbvNumeric {
        return cannotCastJsonbValue(v.type_, c"smallint".as_ptr(), (*fcinfo).context);
    }

    retValue = DirectFunctionCall1(numeric_int2, NumericGetDatum(v.val.numeric));

    PG_FREE_IF_COPY(fcinfo, in_, 0);

    retValue
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_int4(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let mut v: JsonbValue = zeroed(); /* uninitialized in the C */
    let retValue: Datum;

    if !JsonbExtractScalar(&raw mut (*in_).root, &raw mut v) {
        return cannotCastJsonbValue(v.type_, c"integer".as_ptr(), (*fcinfo).context);
    }

    if v.type_ == jbvNull {
        PG_FREE_IF_COPY(fcinfo, in_, 0);
        PG_RETURN_NULL!(fcinfo);
    }

    if v.type_ != jbvNumeric {
        return cannotCastJsonbValue(v.type_, c"integer".as_ptr(), (*fcinfo).context);
    }

    retValue = DirectFunctionCall1(numeric_int4, NumericGetDatum(v.val.numeric));

    PG_FREE_IF_COPY(fcinfo, in_, 0);

    retValue
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_int8(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let mut v: JsonbValue = zeroed(); /* uninitialized in the C */
    let retValue: Datum;

    if !JsonbExtractScalar(&raw mut (*in_).root, &raw mut v) {
        return cannotCastJsonbValue(v.type_, c"bigint".as_ptr(), (*fcinfo).context);
    }

    if v.type_ == jbvNull {
        PG_FREE_IF_COPY(fcinfo, in_, 0);
        PG_RETURN_NULL!(fcinfo);
    }

    if v.type_ != jbvNumeric {
        return cannotCastJsonbValue(v.type_, c"bigint".as_ptr(), (*fcinfo).context);
    }

    retValue = DirectFunctionCall1(numeric_int8, NumericGetDatum(v.val.numeric));

    PG_FREE_IF_COPY(fcinfo, in_, 0);

    retValue
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_float4(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let mut v: JsonbValue = zeroed(); /* uninitialized in the C */
    let retValue: Datum;

    if !JsonbExtractScalar(&raw mut (*in_).root, &raw mut v) {
        return cannotCastJsonbValue(v.type_, c"real".as_ptr(), (*fcinfo).context);
    }

    if v.type_ == jbvNull {
        PG_FREE_IF_COPY(fcinfo, in_, 0);
        PG_RETURN_NULL!(fcinfo);
    }

    if v.type_ != jbvNumeric {
        return cannotCastJsonbValue(v.type_, c"real".as_ptr(), (*fcinfo).context);
    }

    retValue = DirectFunctionCall1(numeric_float4, NumericGetDatum(v.val.numeric));

    PG_FREE_IF_COPY(fcinfo, in_, 0);

    retValue
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_float8(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let mut v: JsonbValue = zeroed(); /* uninitialized in the C */
    let retValue: Datum;

    if !JsonbExtractScalar(&raw mut (*in_).root, &raw mut v) {
        return cannotCastJsonbValue(v.type_, c"double precision".as_ptr(), (*fcinfo).context);
    }

    if v.type_ == jbvNull {
        PG_FREE_IF_COPY(fcinfo, in_, 0);
        PG_RETURN_NULL!(fcinfo);
    }

    if v.type_ != jbvNumeric {
        return cannotCastJsonbValue(v.type_, c"double precision".as_ptr(), (*fcinfo).context);
    }

    retValue = DirectFunctionCall1(numeric_float8, NumericGetDatum(v.val.numeric));

    PG_FREE_IF_COPY(fcinfo, in_, 0);

    retValue
}

/*
 * Convert jsonb to a C-string stripping quotes from scalar strings.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsonbUnquote(jb: *mut Jsonb) -> *mut c_char {
    pg_func!(JsonbUnquote);
    if JB_ROOT_IS_SCALAR(jb) {
        let mut v: JsonbValue = zeroed(); /* uninitialized in the C */

        let _ = JsonbExtractScalar(&raw mut (*jb).root, &raw mut v);

        if v.type_ == jbvString {
            /* the int length is converted to pnstrdup's Size */
            pnstrdup(v.val.string.val, v.val.string.len as Size)
        } else if v.type_ == jbvBool {
            pstrdup(if v.val.boolean {
                c"true".as_ptr()
            } else {
                c"false".as_ptr()
            })
        } else if v.type_ == jbvNumeric {
            DatumGetCString(DirectFunctionCall1(
                numeric_out,
                PointerGetDatum(v.val.numeric),
            ))
        } else if v.type_ == jbvNull {
            pstrdup(c"null".as_ptr())
        } else {
            /* the enum is passed for %d */
            elog!(ERROR, "unrecognized jsonb value type %d", v.type_ as c_int);
            /* return NULL; not reached */
        }
    } else {
        JsonbToCString(null_mut(), &raw mut (*jb).root, VARSIZE(jb) as c_int)
    }
}
