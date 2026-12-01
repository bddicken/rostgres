/*-------------------------------------------------------------------------
 *
 * jsonfuncs.rs
 *		Functions to process JSON data types.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/jsonfuncs.rs
 *
 * Ported from jsonfuncs.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, zeroed};
use core::ptr::{null, null_mut};

use pg_sys::libc::{INT_MIN, errno, memcmp, memcpy, memset, strcmp, strlen};
use pg_sys::*;

pg_check_decl!(pg_parse_json_or_errsave(_, _, _));
pg_check_decl!(makeJsonLexContext(_, _, _));
pg_check_decl!(jsonb_object_keys(_));
pg_check_decl!(json_errsave_error(_, _, _));
pg_check_decl!(json_object_keys(_));
pg_check_decl!(json_object_field(_));
pg_check_decl!(jsonb_object_field(_));
pg_check_decl!(json_object_field_text(_));
pg_check_decl!(jsonb_object_field_text(_));
pg_check_decl!(json_array_element(_));
pg_check_decl!(jsonb_array_element(_));
pg_check_decl!(json_array_element_text(_));
pg_check_decl!(jsonb_array_element_text(_));
pg_check_decl!(json_extract_path(_));
pg_check_decl!(json_extract_path_text(_));
pg_check_decl!(jsonb_extract_path(_));
pg_check_decl!(jsonb_extract_path_text(_));
pg_check_decl!(jsonb_get_element(_, _, _, _, _));
pg_check_decl!(jsonb_set_element(_, _, _, _));
pg_check_decl!(json_array_length(_));
pg_check_decl!(jsonb_array_length(_));
pg_check_decl!(json_each(_));
pg_check_decl!(jsonb_each(_));
pg_check_decl!(json_each_text(_));
pg_check_decl!(jsonb_each_text(_));
pg_check_decl!(jsonb_array_elements(_));
pg_check_decl!(jsonb_array_elements_text(_));
pg_check_decl!(json_array_elements(_));
pg_check_decl!(json_array_elements_text(_));
pg_check_decl!(jsonb_populate_record(_));
pg_check_decl!(jsonb_populate_record_valid(_));
pg_check_decl!(jsonb_to_record(_));
pg_check_decl!(json_populate_record(_));
pg_check_decl!(json_to_record(_));
pg_check_decl!(json_populate_type(_, _, _, _, _, _, _, _, _));
pg_check_decl!(jsonb_populate_recordset(_));
pg_check_decl!(jsonb_to_recordset(_));
pg_check_decl!(json_populate_recordset(_));
pg_check_decl!(json_to_recordset(_));
pg_check_decl!(json_strip_nulls(_));
pg_check_decl!(jsonb_strip_nulls(_));
pg_check_decl!(jsonb_pretty(_));
pg_check_decl!(jsonb_concat(_));
pg_check_decl!(jsonb_delete(_));
pg_check_decl!(jsonb_delete_array(_));
pg_check_decl!(jsonb_delete_idx(_));
pg_check_decl!(jsonb_set(_));
pg_check_decl!(jsonb_set_lax(_));
pg_check_decl!(jsonb_delete_path(_));
pg_check_decl!(jsonb_insert(_));
pg_check_decl!(parse_jsonb_index_flags(_));
pg_check_decl!(iterate_jsonb_values(_, _, _, _));
pg_check_decl!(iterate_json_values(_, _, _, _));
pg_check_decl!(transform_jsonb_string_values(_, _, _));
pg_check_decl!(transform_json_string_values(_, _, _));
pg_check_decl!(json_get_first_token(_, _));
pg_check_decl!(json_categorize_type(_, _, _, _));

/* Operations available for setPath */
const JB_PATH_CREATE: c_int = 0x0001;
const JB_PATH_DELETE: c_int = 0x0002;
const JB_PATH_REPLACE: c_int = 0x0004;
const JB_PATH_INSERT_BEFORE: c_int = 0x0008;
const JB_PATH_INSERT_AFTER: c_int = 0x0010;
const JB_PATH_CREATE_OR_INSERT: c_int =
    JB_PATH_INSERT_BEFORE | JB_PATH_INSERT_AFTER | JB_PATH_CREATE;
const JB_PATH_FILL_GAPS: c_int = 0x0020;
const JB_PATH_CONSISTENT_POSITION: c_int = 0x0040;

/* state for json_object_keys */
#[repr(C)]
struct OkeysState {
    lex: *mut JsonLexContext,
    result: *mut *mut c_char,
    result_size: c_int,
    result_count: c_int,
    sent_count: c_int,
}

/* state for iterate_json_values function */
#[repr(C)]
struct IterateJsonStringValuesState {
    lex: *mut JsonLexContext,
    action: JsonIterateStringValuesAction, /* an action that will be applied
                                            * to each json value */
    action_state: *mut c_void, /* any necessary context for iteration */
    flags: uint32,             /* what kind of elements from a json we want
                                * to iterate */
}

/* state for transform_json_string_values function */
#[repr(C)]
struct TransformJsonStringValuesState {
    lex: *mut JsonLexContext,
    strval: StringInfo, /* resulting json */
    action: JsonTransformStringValuesAction, /* an action that will be applied
                         * to each json value */
    action_state: *mut c_void, /* any necessary context for transformation */
}

/* state for json_get* functions */
#[repr(C)]
struct GetState {
    lex: *mut JsonLexContext,
    tresult: *mut text,
    result_start: *const c_char,
    normalize_results: bool,
    next_scalar: bool,
    npath: c_int,                 /* length of each path-related array */
    path_names: *mut *mut c_char, /* field name(s) being sought */
    path_indexes: *mut c_int,     /* array index(es) being sought */
    pathok: *mut bool,            /* is path matched to current depth? */
    array_cur_index: *mut c_int,  /* current element index at each path
                                   * level */
}

/* state for json_array_length */
#[repr(C)]
struct AlenState {
    lex: *mut JsonLexContext,
    count: c_int,
}

/* state for json_each */
#[repr(C)]
struct EachState {
    lex: *mut JsonLexContext,
    tuple_store: *mut Tuplestorestate,
    ret_tdesc: TupleDesc,
    tmp_cxt: MemoryContext,
    result_start: *const c_char,
    normalize_results: bool,
    next_scalar: bool,
    normalized_scalar: *mut c_char,
}

/* state for json_array_elements */
#[repr(C)]
struct ElementsState {
    lex: *mut JsonLexContext,
    function_name: *const c_char,
    tuple_store: *mut Tuplestorestate,
    ret_tdesc: TupleDesc,
    tmp_cxt: MemoryContext,
    result_start: *const c_char,
    normalize_results: bool,
    next_scalar: bool,
    normalized_scalar: *mut c_char,
}

/* state for get_json_object_as_hash */
#[repr(C)]
struct JHashState {
    lex: *mut JsonLexContext,
    function_name: *const c_char,
    hash: *mut HTAB,
    saved_scalar: *mut c_char,
    save_json_start: *const c_char,
    saved_token_type: JsonTokenType,
}

/* hashtable element */
#[repr(C)]
struct JsonHashEntry {
    fname: [c_char; NAMEDATALEN as usize], /* hash key (MUST BE FIRST) */
    val: *mut c_char,
    type_: JsonTokenType,
}

/* structure to cache type I/O metadata needed for populate_scalar() */
#[repr(C)]
struct ScalarIOData {
    typioparam: Oid,
    typiofunc: FmgrInfo,
}

/* these two structures are used recursively */
/* (the C's typedefs of ColumnIOData and RecordIOData need no counterpart) */

/* structure to cache metadata needed for populate_array() */
#[repr(C)]
#[derive(Clone, Copy)]
struct ArrayIOData {
    element_info: *mut ColumnIOData, /* metadata cache */
    element_type: Oid,               /* array element type id */
    element_typmod: int32,           /* array element type modifier */
}

/* structure to cache metadata needed for populate_composite() */
#[repr(C)]
#[derive(Clone, Copy)]
struct CompositeIOData {
    /*
     * We use pointer to a RecordIOData here because variable-length struct
     * RecordIOData can't be used directly in ColumnIOData.io union
     */
    record_io: *mut RecordIOData, /* metadata cache for populate_record() */
    tupdesc: TupleDesc,           /* cached tuple descriptor */
    /* these fields differ from target type only if domain over composite: */
    base_typid: Oid,    /* base type id */
    base_typmod: int32, /* base type modifier */
    /* this field is used only if target type is domain over composite: */
    domain_info: *mut c_void, /* opaque cache for domain checks */
}

/* structure to cache metadata needed for populate_domain() */
#[repr(C)]
#[derive(Clone, Copy)]
struct DomainIOData {
    base_io: *mut ColumnIOData, /* metadata cache */
    base_typid: Oid,            /* base type id */
    base_typmod: int32,         /* base type modifier */
    domain_info: *mut c_void,   /* opaque cache for domain checks */
}

/* enumeration type categories */
/*
 * The C enum has no negative values, so its type is unsigned int, as
 * bindgen would give it.
 */
type TypeCat = c_uint;
const TYPECAT_SCALAR: TypeCat = b's' as TypeCat;
const TYPECAT_ARRAY: TypeCat = b'a' as TypeCat;
const TYPECAT_COMPOSITE: TypeCat = b'c' as TypeCat;
const TYPECAT_COMPOSITE_DOMAIN: TypeCat = b'C' as TypeCat;
const TYPECAT_DOMAIN: TypeCat = b'd' as TypeCat;

/* these two are stolen from hstore / record_out, used in populate_record* */

/* structure to cache record metadata needed for populate_record_field() */
#[repr(C)]
struct ColumnIOData {
    typid: Oid,      /* column type id */
    typmod: int32,   /* column type modifier */
    typcat: TypeCat, /* column type category */
    scalar_io: ScalarIOData, /* metadata cache for direct conversion
                      * through input function */
    io: ColumnIOData_io, /* metadata cache for various column type
                          * categories */
}

/* the C's anonymous union ColumnIOData.io */
#[repr(C)]
#[derive(Clone, Copy)]
union ColumnIOData_io {
    array: ArrayIOData,
    composite: CompositeIOData,
    domain: DomainIOData,
}

/* structure to cache record metadata needed for populate_record() */
#[repr(C)]
struct RecordIOData {
    record_type: Oid,
    record_typmod: int32,
    ncolumns: c_int,
    columns: [ColumnIOData; 0], /* FLEXIBLE_ARRAY_MEMBER */
}

/* per-query cache for populate_record_worker and populate_recordset_worker */
#[repr(C)]
struct PopulateRecordCache {
    argtype: Oid,           /* declared type of the record argument */
    c: ColumnIOData,        /* metadata cache for populate_composite() */
    fn_mcxt: MemoryContext, /* where this is stored */
}

/* per-call state for populate_recordset */
#[repr(C)]
struct PopulateRecordsetState {
    lex: *mut JsonLexContext,
    function_name: *const c_char,
    json_hash: *mut HTAB,
    saved_scalar: *mut c_char,
    save_json_start: *const c_char,
    saved_token_type: JsonTokenType,
    tuple_store: *mut Tuplestorestate,
    rec: HeapTupleHeader,
    cache: *mut PopulateRecordCache,
}

/* common data for populate_array_json() and populate_array_dim_jsonb() */
#[repr(C)]
struct PopulateArrayContext {
    astate: *mut ArrayBuildState, /* array build state */
    aio: *mut ArrayIOData,        /* metadata cache */
    acxt: MemoryContext,          /* array build memory context */
    mcxt: MemoryContext,          /* cache memory context */
    colname: *const c_char,       /* for diagnostics only */
    dims: *mut c_int,             /* dimensions */
    sizes: *mut c_int,            /* current dimension counters */
    ndims: c_int,                 /* number of dimensions */
    escontext: *mut Node,         /* For soft-error handling */
}

/* state for populate_array_json() */
#[repr(C)]
struct PopulateArrayState {
    lex: *mut JsonLexContext,       /* json lexer */
    ctx: *mut PopulateArrayContext, /* context */
    element_start: *const c_char,   /* start of the current array element */
    element_scalar: *mut c_char,    /* current array element token if it is a
                                     * scalar */
    element_type: JsonTokenType, /* current array element type */
}

/* state for json_strip_nulls */
#[repr(C)]
struct StripnullState {
    lex: *mut JsonLexContext,
    strval: StringInfo,
    skip_next_null: bool,
    strip_in_arrays: bool,
}

/* structure for generalized json/jsonb value passing */
#[repr(C)]
struct JsValue {
    is_json: bool, /* json/jsonb */
    val: JsValue_val,
}

/* the C's anonymous union JsValue.val */
#[repr(C)]
#[derive(Clone, Copy)]
union JsValue_val {
    json: JsValue_val_json, /* json value */

    jsonb: *mut JsonbValue, /* jsonb value */
}

/* the C's anonymous struct JsValue.val.json */
#[repr(C)]
#[derive(Clone, Copy)]
struct JsValue_val_json {
    str: *const c_char,   /* json string */
    len: c_int,           /* json string length or -1 if null-terminated */
    type_: JsonTokenType, /* json type */
}

#[repr(C)]
struct JsObject {
    is_json: bool, /* json/jsonb */
    val: JsObject_val,
}

/* the C's anonymous union JsObject.val */
#[repr(C)]
#[derive(Clone, Copy)]
union JsObject_val {
    json_hash: *mut HTAB,
    jsonb_cont: *mut JsonbContainer,
}

/* useful macros for testing JsValue properties */
/// ```c
/// #define JsValueIsNull(jsv) \
///     ((jsv)->is_json ?  \
///         (!(jsv)->val.json.str || (jsv)->val.json.type == JSON_TOKEN_NULL) : \
///         (!(jsv)->val.jsonb || (jsv)->val.jsonb->type == jbvNull))
/// ```
#[inline(always)]
unsafe fn JsValueIsNull(jsv: *const JsValue) -> bool {
    if (*jsv).is_json {
        (*jsv).val.json.str.is_null() || (*jsv).val.json.type_ == JSON_TOKEN_NULL
    } else {
        (*jsv).val.jsonb.is_null() || (*(*jsv).val.jsonb).type_ == jbvNull
    }
}

/// ```c
/// #define JsValueIsString(jsv) \
///     ((jsv)->is_json ? (jsv)->val.json.type == JSON_TOKEN_STRING \
///         : ((jsv)->val.jsonb && (jsv)->val.jsonb->type == jbvString))
/// ```
#[inline(always)]
unsafe fn JsValueIsString(jsv: *const JsValue) -> bool {
    if (*jsv).is_json {
        (*jsv).val.json.type_ == JSON_TOKEN_STRING
    } else {
        !(*jsv).val.jsonb.is_null() && (*(*jsv).val.jsonb).type_ == jbvString
    }
}

/// ```c
/// #define JsObjectIsEmpty(jso) \
///     ((jso)->is_json \
///         ? hash_get_num_entries((jso)->val.json_hash) == 0 \
///         : ((jso)->val.jsonb_cont == NULL || \
///            JsonContainerSize((jso)->val.jsonb_cont) == 0))
/// ```
#[inline(always)]
unsafe fn JsObjectIsEmpty(jso: *const JsObject) -> bool {
    if (*jso).is_json {
        hash_get_num_entries((*jso).val.json_hash) == 0
    } else {
        (*jso).val.jsonb_cont.is_null() || JsonContainerSize((*jso).val.jsonb_cont) == 0
    }
}

/// ```c
/// #define JsObjectFree(jso) \
///     do { \
///         if ((jso)->is_json) \
///             hash_destroy((jso)->val.json_hash); \
///     } while (0)
/// ```
#[inline(always)]
unsafe fn JsObjectFree(jso: *mut JsObject) {
    if (*jso).is_json {
        hash_destroy((*jso).val.json_hash);
    }
}

/*
 * The C declares the file's static functions here, in groups: the semantic
 * action functions of each SQL function family, the common workers, and the
 * helpers of populate_record[set], of jsonb_delete, jsonb_set and
 * jsonb_concat (IteratorConcat, setPath, setPathObject, setPathArray), of
 * iterate_json_values and of transform_json_string_values.  Forward
 * declarations have no Rust equivalent.
 */

/*
 * pg_parse_json_or_errsave
 *
 * This function is like pg_parse_json, except that it does not return a
 * JsonParseErrorType. Instead, in case of any failure, this function will
 * save error data into *escontext if that's an ErrorSaveContext, otherwise
 * ereport(ERROR).
 *
 * Returns a boolean indicating success or failure (failure will only be
 * returned when escontext is an ErrorSaveContext).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_parse_json_or_errsave(
    lex: *mut JsonLexContext,
    sem: *const JsonSemAction,
    escontext: *mut Node,
) -> bool {
    let result: JsonParseErrorType;

    result = pg_parse_json(lex, sem);
    if result != JSON_SUCCESS {
        json_errsave_error(result, lex, escontext);
        return false;
    }
    true
}

/*
 * makeJsonLexContext
 *
 * This is like makeJsonLexContextCstringLen, but it accepts a text value
 * directly.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn makeJsonLexContext(
    lex: *mut JsonLexContext,
    mut json: *mut text,
    need_escapes: bool,
) -> *mut JsonLexContext {
    /*
     * Most callers pass a detoasted datum, but it's not clear that they all
     * do.  pg_detoast_datum_packed() is cheap insurance.
     */
    json = pg_detoast_datum_packed(json);

    makeJsonLexContextCstringLen(
        lex,
        VARDATA_ANY(json),
        VARSIZE_ANY_EXHDR(json),
        GetDatabaseEncoding(),
        need_escapes,
    )
}

/*
 * SQL function json_object_keys
 *
 * Returns the set of keys for the object argument.
 *
 * This SRF operates in value-per-call mode. It processes the
 * object during the first call, and the keys are simply stashed
 * in an array, whose size is expanded as necessary. This is probably
 * safe enough for a list of keys of a single object, since they are
 * limited in size to NAMEDATALEN and the number of keys is unlikely to
 * be so huge that it has major memory implications.
 */
/* the C's `1 * sizeof(char)` is kept */
#[allow(clippy::identity_op)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_object_keys(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(jsonb_object_keys);
    let mut funcctx: *mut FuncCallContext;
    let mut state: *mut OkeysState;

    if SRF_IS_FIRSTCALL(fcinfo) {
        let oldcontext: MemoryContext;
        let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
        let mut skipNested: bool = false;
        let mut it: *mut JsonbIterator;
        let mut v = MaybeUninit::<JsonbValue>::uninit();
        let mut r: JsonbIteratorToken;

        if JB_ROOT_IS_SCALAR(jb) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("cannot call %s on a scalar", c"jsonb_object_keys".as_ptr())
            );
        } else if JB_ROOT_IS_ARRAY(jb) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("cannot call %s on an array", c"jsonb_object_keys".as_ptr())
            );
        }

        funcctx = SRF_FIRSTCALL_INIT(fcinfo);
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        state = palloc_object::<OkeysState>();

        /* the uint32 count is converted to int by the assignment */
        (*state).result_size = JB_ROOT_COUNT(jb) as c_int;
        (*state).result_count = 0;
        (*state).sent_count = 0;
        (*state).result = palloc_array::<*mut c_char>((*state).result_size as Size);

        it = JsonbIteratorInit(&raw mut (*jb).root);

        loop {
            r = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), skipNested);
            if r == WJB_DONE {
                break;
            }

            skipNested = true;

            if r == WJB_KEY {
                let cstr: *mut c_char;

                /* int + size_t: computed in size_t */
                cstr = palloc(
                    ((*v.as_ptr()).val.string.len as Size).wrapping_add(1 * size_of::<c_char>()),
                ) as *mut c_char;
                memcpy(
                    cstr as *mut c_void,
                    (*v.as_ptr()).val.string.val as *const c_void,
                    (*v.as_ptr()).val.string.len as Size,
                );
                *cstr.offset((*v.as_ptr()).val.string.len as isize) = b'\0' as c_char;
                *(*state).result.offset((*state).result_count as isize) = cstr;
                (*state).result_count += 1;
            }
        }

        MemoryContextSwitchTo(oldcontext);
        (*funcctx).user_fctx = state as *mut c_void;
    }

    funcctx = SRF_PERCALL_SETUP(fcinfo);
    state = (*funcctx).user_fctx as *mut OkeysState;

    if (*state).sent_count < (*state).result_count {
        let nxt: *mut c_char = *(*state).result.offset((*state).sent_count as isize);
        (*state).sent_count += 1;

        SRF_RETURN_NEXT!(fcinfo, funcctx, CStringGetTextDatum(nxt));
    }

    SRF_RETURN_DONE!(fcinfo, funcctx);
}

/*
 * Report a JSON error.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_errsave_error(
    error: JsonParseErrorType,
    lex: *mut JsonLexContext,
    escontext: *mut Node,
) {
    pg_func!(json_errsave_error);
    if error == JSON_UNICODE_HIGH_ESCAPE
        || error == JSON_UNICODE_UNTRANSLATABLE
        || error == JSON_UNICODE_CODE_POINT_ZERO
    {
        errsave!(
            escontext,
            errcode(ERRCODE_UNTRANSLATABLE_CHARACTER),
            errmsg!("unsupported Unicode escape sequence"),
            errdetail_internal!("%s", json_errdetail(error, lex)),
            report_json_context(lex)
        );
    } else if error == JSON_SEM_ACTION_FAILED {
        /* semantic action function had better have reported something */
        if !SOFT_ERROR_OCCURRED(escontext) {
            elog!(
                ERROR,
                "JSON semantic action function did not provide error information"
            );
        }
    } else {
        errsave!(
            escontext,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("invalid input syntax for type %s", c"json".as_ptr()),
            errdetail_internal!("%s", json_errdetail(error, lex)),
            report_json_context(lex)
        );
    }
}

/*
 * Report a CONTEXT line for bogus JSON input.
 *
 * lex->token_terminator must be set to identify the spot where we detected
 * the error.  Note that lex->token_start might be NULL, in case we recognized
 * error at EOF.
 *
 * The return value isn't meaningful, but we make it non-void so that this
 * can be invoked inside ereport().
 */
unsafe fn report_json_context(lex: *mut JsonLexContext) -> c_int {
    let mut context_start: *const c_char;
    let context_end: *const c_char;
    let line_start: *const c_char;
    let ctxt: *mut c_char;
    let ctxtlen: c_int;
    let prefix: *const c_char;
    let suffix: *const c_char;

    /* Choose boundaries for the part of the input we will display */
    line_start = (*lex).line_start;
    context_start = line_start;
    context_end = (*lex).token_terminator;
    Assert!(context_end >= context_start);

    /* Advance until we are close enough to context_end */
    while context_end.offset_from(context_start) >= 50 {
        /* Advance to next multibyte character */
        if IS_HIGHBIT_SET(*context_start) != 0 {
            context_start =
                context_start.offset(pg_mblen_range(context_start, context_end) as isize);
        } else {
            context_start = context_start.offset(1);
        }
    }

    /*
     * We add "..." to indicate that the excerpt doesn't start at the
     * beginning of the line ... but if we're within 3 characters of the
     * beginning of the line, we might as well just show the whole line.
     */
    if context_start.offset_from(line_start) <= 3 {
        context_start = line_start;
    }

    /* Get a null-terminated copy of the data to present */
    /* the ptrdiff_t is converted to int by the assignment */
    ctxtlen = context_end.offset_from(context_start) as c_int;
    ctxt = palloc(ctxtlen.wrapping_add(1) as Size) as *mut c_char;
    memcpy(
        ctxt as *mut c_void,
        context_start as *const c_void,
        ctxtlen as Size,
    );
    *ctxt.offset(ctxtlen as isize) = b'\0' as c_char;

    /*
     * Show the context, prefixing "..." if not starting at start of line, and
     * suffixing "..." if not ending at end of line.
     */
    prefix = if context_start > line_start {
        c"...".as_ptr()
    } else {
        c"".as_ptr()
    };
    /* ptrdiff_t < size_t: the ptrdiff_t is converted to size_t */
    suffix = if (*lex).token_type != JSON_TOKEN_END
        && (context_end.offset_from((*lex).input) as Size) < (*lex).input_length
        && *context_end != b'\n' as c_char
        && *context_end != b'\r' as c_char
    {
        c"...".as_ptr()
    } else {
        c"".as_ptr()
    };

    return errcontext!(
        "JSON data, line %d: %s%s%s",
        (*lex).line_number,
        prefix,
        ctxt,
        suffix
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_object_keys(fcinfo: FunctionCallInfo) -> Datum {
    let mut funcctx: *mut FuncCallContext;
    let mut state: *mut OkeysState;

    if SRF_IS_FIRSTCALL(fcinfo) {
        let json: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
        let mut lex = MaybeUninit::<JsonLexContext>::uninit();
        let sem: *mut JsonSemAction;
        let oldcontext: MemoryContext;

        funcctx = SRF_FIRSTCALL_INIT(fcinfo);
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        state = palloc_object::<OkeysState>();
        sem = palloc0_object::<JsonSemAction>();

        (*state).lex = makeJsonLexContext(lex.as_mut_ptr(), json, true);
        (*state).result_size = 256;
        (*state).result_count = 0;
        (*state).sent_count = 0;
        (*state).result = palloc_array::<*mut c_char>(256);

        (*sem).semstate = state as *mut c_void;
        (*sem).array_start = Some(okeys_array_start);
        (*sem).scalar = Some(okeys_scalar);
        (*sem).object_field_start = Some(okeys_object_field_start);
        /* remainder are all NULL, courtesy of palloc0 above */

        pg_parse_json_or_ereport(lex.as_mut_ptr(), sem);
        /* keys are now in state->result */

        freeJsonLexContext(lex.as_mut_ptr());
        pfree(sem as *mut c_void);

        MemoryContextSwitchTo(oldcontext);
        (*funcctx).user_fctx = state as *mut c_void;
    }

    funcctx = SRF_PERCALL_SETUP(fcinfo);
    state = (*funcctx).user_fctx as *mut OkeysState;

    if (*state).sent_count < (*state).result_count {
        let nxt: *mut c_char = *(*state).result.offset((*state).sent_count as isize);
        (*state).sent_count += 1;

        SRF_RETURN_NEXT!(fcinfo, funcctx, CStringGetTextDatum(nxt));
    }

    SRF_RETURN_DONE!(fcinfo, funcctx);
}

unsafe extern "C" fn okeys_object_field_start(
    state: *mut c_void,
    fname: *mut c_char,
    isnull: bool,
) -> JsonParseErrorType {
    let _ = isnull;
    let _state: *mut OkeysState = state as *mut OkeysState;

    /* only collecting keys for the top level object */
    if (*(*_state).lex).lex_level != 1 {
        return JSON_SUCCESS;
    }

    /* enlarge result array if necessary */
    if (*_state).result_count >= (*_state).result_size {
        (*_state).result_size = (*_state).result_size.wrapping_mul(2);
        /* sizeof * int: computed in size_t */
        (*_state).result = repalloc(
            (*_state).result as *mut c_void,
            size_of::<*mut c_char>().wrapping_mul((*_state).result_size as Size),
        ) as *mut *mut c_char;
    }

    /* save a copy of the field name */
    *(*_state).result.offset((*_state).result_count as isize) = pstrdup(fname);
    (*_state).result_count += 1;

    JSON_SUCCESS
}

unsafe extern "C" fn okeys_array_start(state: *mut c_void) -> JsonParseErrorType {
    pg_func!(okeys_array_start);
    let _state: *mut OkeysState = state as *mut OkeysState;

    /* top level must be a json object */
    if (*(*_state).lex).lex_level == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot call %s on an array", c"json_object_keys".as_ptr())
        );
    }

    JSON_SUCCESS
}

unsafe extern "C" fn okeys_scalar(
    state: *mut c_void,
    token: *mut c_char,
    tokentype: JsonTokenType,
) -> JsonParseErrorType {
    pg_func!(okeys_scalar);
    let _ = (token, tokentype);
    let _state: *mut OkeysState = state as *mut OkeysState;

    /* top level must be a json object */
    if (*(*_state).lex).lex_level == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot call %s on a scalar", c"json_object_keys".as_ptr())
        );
    }

    JSON_SUCCESS
}

/*
 * json and jsonb getter functions
 * these implement the -> ->> #> and #>> operators
 * and the json{b?}_extract_path*(json, text, ...) functions
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_object_field(fcinfo: FunctionCallInfo) -> Datum {
    let json: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let fname: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let mut fnamestr: *mut c_char = text_to_cstring(fname);
    let result: *mut text;

    result = get_worker(json, &raw mut fnamestr, null_mut(), 1, false);

    if !result.is_null() {
        return PointerGetDatum(result);
    } else {
        PG_RETURN_NULL!(fcinfo);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_object_field(fcinfo: FunctionCallInfo) -> Datum {
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let key: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let v: *mut JsonbValue;
    let mut vbuf = MaybeUninit::<JsonbValue>::uninit();

    if !JB_ROOT_IS_OBJECT(jb) {
        PG_RETURN_NULL!(fcinfo);
    }

    v = getKeyJsonValueFromContainer(
        &raw mut (*jb).root,
        VARDATA_ANY(key),
        VARSIZE_ANY_EXHDR(key) as c_int,
        vbuf.as_mut_ptr(),
    );

    if !v.is_null() {
        return PointerGetDatum(JsonbValueToJsonb(v));
    }

    PG_RETURN_NULL!(fcinfo);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_object_field_text(fcinfo: FunctionCallInfo) -> Datum {
    let json: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let fname: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let mut fnamestr: *mut c_char = text_to_cstring(fname);
    let result: *mut text;

    result = get_worker(json, &raw mut fnamestr, null_mut(), 1, true);

    if !result.is_null() {
        return PointerGetDatum(result);
    } else {
        PG_RETURN_NULL!(fcinfo);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_object_field_text(fcinfo: FunctionCallInfo) -> Datum {
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let key: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let v: *mut JsonbValue;
    let mut vbuf = MaybeUninit::<JsonbValue>::uninit();

    if !JB_ROOT_IS_OBJECT(jb) {
        PG_RETURN_NULL!(fcinfo);
    }

    v = getKeyJsonValueFromContainer(
        &raw mut (*jb).root,
        VARDATA_ANY(key),
        VARSIZE_ANY_EXHDR(key) as c_int,
        vbuf.as_mut_ptr(),
    );

    if !v.is_null() && (*v).type_ != jbvNull {
        return PointerGetDatum(JsonbValueAsText(v));
    }

    PG_RETURN_NULL!(fcinfo);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_array_element(fcinfo: FunctionCallInfo) -> Datum {
    let json: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let mut element: c_int = PG_GETARG_INT32(fcinfo, 1);
    let result: *mut text;

    result = get_worker(json, null_mut(), &raw mut element, 1, false);

    if !result.is_null() {
        return PointerGetDatum(result);
    } else {
        PG_RETURN_NULL!(fcinfo);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_array_element(fcinfo: FunctionCallInfo) -> Datum {
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let mut element: c_int = PG_GETARG_INT32(fcinfo, 1);
    let v: *mut JsonbValue;

    if !JB_ROOT_IS_ARRAY(jb) {
        PG_RETURN_NULL!(fcinfo);
    }

    /* Handle negative subscript */
    if element < 0 {
        let nelements: uint32 = JB_ROOT_COUNT(jb);

        if pg_abs_s32(element) > nelements {
            PG_RETURN_NULL!(fcinfo);
        } else {
            /* int += uint32: computed in uint32, converted back to int */
            element = (element as uint32).wrapping_add(nelements) as c_int;
        }
    }

    v = getIthJsonbValueFromContainer(&raw mut (*jb).root, element as uint32);
    if !v.is_null() {
        return PointerGetDatum(JsonbValueToJsonb(v));
    }

    PG_RETURN_NULL!(fcinfo);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_array_element_text(fcinfo: FunctionCallInfo) -> Datum {
    let json: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let mut element: c_int = PG_GETARG_INT32(fcinfo, 1);
    let result: *mut text;

    result = get_worker(json, null_mut(), &raw mut element, 1, true);

    if !result.is_null() {
        return PointerGetDatum(result);
    } else {
        PG_RETURN_NULL!(fcinfo);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_array_element_text(fcinfo: FunctionCallInfo) -> Datum {
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let mut element: c_int = PG_GETARG_INT32(fcinfo, 1);
    let v: *mut JsonbValue;

    if !JB_ROOT_IS_ARRAY(jb) {
        PG_RETURN_NULL!(fcinfo);
    }

    /* Handle negative subscript */
    if element < 0 {
        let nelements: uint32 = JB_ROOT_COUNT(jb);

        if pg_abs_s32(element) > nelements {
            PG_RETURN_NULL!(fcinfo);
        } else {
            /* int += uint32: computed in uint32, converted back to int */
            element = (element as uint32).wrapping_add(nelements) as c_int;
        }
    }

    v = getIthJsonbValueFromContainer(&raw mut (*jb).root, element as uint32);

    if !v.is_null() && (*v).type_ != jbvNull {
        return PointerGetDatum(JsonbValueAsText(v));
    }

    PG_RETURN_NULL!(fcinfo);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_extract_path(fcinfo: FunctionCallInfo) -> Datum {
    get_path_all(fcinfo, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_extract_path_text(fcinfo: FunctionCallInfo) -> Datum {
    get_path_all(fcinfo, true)
}

/*
 * common routine for extract_path functions
 */
unsafe fn get_path_all(fcinfo: FunctionCallInfo, as_text: bool) -> Datum {
    let json: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let path: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 1);
    let result: *mut text;
    /* the next three are filled in by deconstruct_array_builtin() */
    let mut pathtext: *mut Datum = null_mut();
    let mut pathnulls: *mut bool = null_mut();
    let mut npath: c_int = 0;
    let tpath: *mut *mut c_char;
    let ipath: *mut c_int;
    let mut i: c_int;

    /*
     * If the array contains any null elements, return NULL, on the grounds
     * that you'd have gotten NULL if any RHS value were NULL in a nested
     * series of applications of the -> operator.  (Note: because we also
     * return NULL for error cases such as no-such-field, this is true
     * regardless of the contents of the rest of the array.)
     */
    if array_contains_nulls(path) {
        PG_RETURN_NULL!(fcinfo);
    }

    deconstruct_array_builtin(
        path,
        TEXTOID as Oid,
        &raw mut pathtext,
        &raw mut pathnulls,
        &raw mut npath,
    );

    tpath = palloc_array::<*mut c_char>(npath as Size);
    ipath = palloc_array::<c_int>(npath as Size);

    i = 0;
    while i < npath {
        Assert!(!*pathnulls.offset(i as isize));
        *tpath.offset(i as isize) = TextDatumGetCString(*pathtext.offset(i as isize));

        /*
         * we have no idea at this stage what structure the document is so
         * just convert anything in the path that we can to an integer and set
         * all the other integers to INT_MIN which will never match.
         */
        if **tpath.offset(i as isize) != b'\0' as c_char {
            let ind: c_int;
            /* set by strtoint() */
            let mut endptr: *mut c_char = null_mut();

            *errno() = 0;
            ind = strtoint(*tpath.offset(i as isize), &raw mut endptr, 10);
            if endptr == *tpath.offset(i as isize) || *endptr != b'\0' as c_char || *errno() != 0 {
                *ipath.offset(i as isize) = INT_MIN;
            } else {
                *ipath.offset(i as isize) = ind;
            }
        } else {
            *ipath.offset(i as isize) = INT_MIN;
        }
        i += 1;
    }

    result = get_worker(json, tpath, ipath, npath, as_text);

    if !result.is_null() {
        return PointerGetDatum(result);
    } else {
        PG_RETURN_NULL!(fcinfo);
    }
}

/*
 * get_worker
 *
 * common worker for all the json getter functions
 *
 * json: JSON object (in text form)
 * tpath[]: field name(s) to extract
 * ipath[]: array index(es) (zero-based) to extract, accepts negatives
 * npath: length of tpath[] and/or ipath[]
 * normalize_results: true to de-escape string and null scalars
 *
 * tpath can be NULL, or any one tpath[] entry can be NULL, if an object
 * field is not to be matched at that nesting level.  Similarly, ipath can
 * be NULL, or any one ipath[] entry can be INT_MIN if an array element is
 * not to be matched at that nesting level (a json datum should never be
 * large enough to have -INT_MIN elements due to MaxAllocSize restriction).
 */
unsafe fn get_worker(
    json: *mut text,
    tpath: *mut *mut c_char,
    ipath: *mut c_int,
    npath: c_int,
    normalize_results: bool,
) -> *mut text {
    let sem: *mut JsonSemAction = palloc0_object::<JsonSemAction>();
    let state: *mut GetState = palloc0_object::<GetState>();

    Assert!(npath >= 0);

    (*state).lex = makeJsonLexContext(null_mut(), json, true);

    /* is it "_as_text" variant? */
    (*state).normalize_results = normalize_results;
    (*state).npath = npath;
    (*state).path_names = tpath;
    (*state).path_indexes = ipath;
    (*state).pathok = palloc0_array::<bool>(npath as Size);
    (*state).array_cur_index = palloc_array::<c_int>(npath as Size);

    if npath > 0 {
        *(*state).pathok.offset(0) = true;
    }

    (*sem).semstate = state as *mut c_void;

    /*
     * Not all variants need all the semantic routines. Only set the ones that
     * are actually needed for maximum efficiency.
     */
    (*sem).scalar = Some(get_scalar);
    if npath == 0 {
        (*sem).object_start = Some(get_object_start);
        (*sem).object_end = Some(get_object_end);
        (*sem).array_start = Some(get_array_start);
        (*sem).array_end = Some(get_array_end);
    }
    if !tpath.is_null() {
        (*sem).object_field_start = Some(get_object_field_start);
        (*sem).object_field_end = Some(get_object_field_end);
    }
    if !ipath.is_null() {
        (*sem).array_start = Some(get_array_start);
        (*sem).array_element_start = Some(get_array_element_start);
        (*sem).array_element_end = Some(get_array_element_end);
    }

    pg_parse_json_or_ereport((*state).lex, sem);
    freeJsonLexContext((*state).lex);

    (*state).tresult
}

unsafe extern "C" fn get_object_start(state: *mut c_void) -> JsonParseErrorType {
    let _state: *mut GetState = state as *mut GetState;
    let lex_level: c_int = (*(*_state).lex).lex_level;

    if lex_level == 0 && (*_state).npath == 0 {
        /*
         * Special case: we should match the entire object.  We only need this
         * at outermost level because at nested levels the match will have
         * been started by the outer field or array element callback.
         */
        (*_state).result_start = (*(*_state).lex).token_start;
    }

    JSON_SUCCESS
}

unsafe extern "C" fn get_object_end(state: *mut c_void) -> JsonParseErrorType {
    let _state: *mut GetState = state as *mut GetState;
    let lex_level: c_int = (*(*_state).lex).lex_level;

    if lex_level == 0 && (*_state).npath == 0 {
        /* Special case: return the entire object */
        let start: *const c_char = (*_state).result_start;
        /* the ptrdiff_t is converted to int by the initialization */
        let len: c_int = (*(*_state).lex).prev_token_terminator.offset_from(start) as c_int;

        (*_state).tresult = cstring_to_text_with_len(start, len);
    }

    JSON_SUCCESS
}

unsafe extern "C" fn get_object_field_start(
    state: *mut c_void,
    fname: *mut c_char,
    isnull: bool,
) -> JsonParseErrorType {
    let _ = isnull;
    let _state: *mut GetState = state as *mut GetState;
    let mut get_next: bool = false;
    let lex_level: c_int = (*(*_state).lex).lex_level;

    if lex_level <= (*_state).npath
        && *(*_state).pathok.offset((lex_level - 1) as isize)
        && !(*_state).path_names.is_null()
        && !(*(*_state).path_names.offset((lex_level - 1) as isize)).is_null()
        && strcmp(
            fname,
            *(*_state).path_names.offset((lex_level - 1) as isize),
        ) == 0
    {
        if lex_level < (*_state).npath {
            /* if not at end of path just mark path ok */
            *(*_state).pathok.offset(lex_level as isize) = true;
        } else {
            /* end of path, so we want this value */
            get_next = true;
        }
    }

    if get_next {
        /* this object overrides any previous matching object */
        (*_state).tresult = null_mut();
        (*_state).result_start = null();

        if (*_state).normalize_results && (*(*_state).lex).token_type == JSON_TOKEN_STRING {
            /* for as_text variants, tell get_scalar to set it for us */
            (*_state).next_scalar = true;
        } else {
            /* for non-as_text variants, just note the json starting point */
            (*_state).result_start = (*(*_state).lex).token_start;
        }
    }

    JSON_SUCCESS
}

unsafe extern "C" fn get_object_field_end(
    state: *mut c_void,
    fname: *mut c_char,
    isnull: bool,
) -> JsonParseErrorType {
    let _state: *mut GetState = state as *mut GetState;
    let mut get_last: bool = false;
    let lex_level: c_int = (*(*_state).lex).lex_level;

    /* same tests as in get_object_field_start */
    if lex_level <= (*_state).npath
        && *(*_state).pathok.offset((lex_level - 1) as isize)
        && !(*_state).path_names.is_null()
        && !(*(*_state).path_names.offset((lex_level - 1) as isize)).is_null()
        && strcmp(
            fname,
            *(*_state).path_names.offset((lex_level - 1) as isize),
        ) == 0
    {
        if lex_level < (*_state).npath {
            /* done with this field so reset pathok */
            *(*_state).pathok.offset(lex_level as isize) = false;
        } else {
            /* end of path, so we want this value */
            get_last = true;
        }
    }

    /* for as_text scalar case, our work is already done */
    if get_last && !(*_state).result_start.is_null() {
        /*
         * make a text object from the string from the previously noted json
         * start up to the end of the previous token (the lexer is by now
         * ahead of us on whatever came after what we're interested in).
         */
        if isnull && (*_state).normalize_results {
            (*_state).tresult = null_mut();
        } else {
            let start: *const c_char = (*_state).result_start;
            /* the ptrdiff_t is converted to int by the initialization */
            let len: c_int = (*(*_state).lex).prev_token_terminator.offset_from(start) as c_int;

            (*_state).tresult = cstring_to_text_with_len(start, len);
        }

        /* this should be unnecessary but let's do it for cleanliness: */
        (*_state).result_start = null();
    }

    JSON_SUCCESS
}

unsafe extern "C" fn get_array_start(state: *mut c_void) -> JsonParseErrorType {
    let _state: *mut GetState = state as *mut GetState;
    let lex_level: c_int = (*(*_state).lex).lex_level;

    if lex_level < (*_state).npath {
        /* Initialize counting of elements in this array */
        *(*_state).array_cur_index.offset(lex_level as isize) = -1;

        /* INT_MIN value is reserved to represent invalid subscript */
        if *(*_state).path_indexes.offset(lex_level as isize) < 0
            && *(*_state).path_indexes.offset(lex_level as isize) != INT_MIN
        {
            /* Negative subscript -- convert to positive-wise subscript */
            let error: JsonParseErrorType;
            /* set by json_count_array_elements(), or it does not return */
            let mut nelements: c_int = 0;

            error = json_count_array_elements((*_state).lex, &raw mut nelements);
            if error != JSON_SUCCESS {
                json_errsave_error(error, (*_state).lex, null_mut());
            }

            /* the subscript is negative and not INT_MIN: no overflow */
            if -*(*_state).path_indexes.offset(lex_level as isize) <= nelements {
                *(*_state).path_indexes.offset(lex_level as isize) += nelements;
            }
        }
    } else if lex_level == 0 && (*_state).npath == 0 {
        /*
         * Special case: we should match the entire array.  We only need this
         * at the outermost level because at nested levels the match will have
         * been started by the outer field or array element callback.
         */
        (*_state).result_start = (*(*_state).lex).token_start;
    }

    JSON_SUCCESS
}

unsafe extern "C" fn get_array_end(state: *mut c_void) -> JsonParseErrorType {
    let _state: *mut GetState = state as *mut GetState;
    let lex_level: c_int = (*(*_state).lex).lex_level;

    if lex_level == 0 && (*_state).npath == 0 {
        /* Special case: return the entire array */
        let start: *const c_char = (*_state).result_start;
        /* the ptrdiff_t is converted to int by the initialization */
        let len: c_int = (*(*_state).lex).prev_token_terminator.offset_from(start) as c_int;

        (*_state).tresult = cstring_to_text_with_len(start, len);
    }

    JSON_SUCCESS
}

unsafe extern "C" fn get_array_element_start(
    state: *mut c_void,
    isnull: bool,
) -> JsonParseErrorType {
    let _ = isnull;
    let _state: *mut GetState = state as *mut GetState;
    let mut get_next: bool = false;
    let lex_level: c_int = (*(*_state).lex).lex_level;

    /* Update array element counter */
    if lex_level <= (*_state).npath {
        let p: *mut c_int = (*_state).array_cur_index.offset((lex_level - 1) as isize);
        *p = (*p).wrapping_add(1);
    }

    if lex_level <= (*_state).npath
        && *(*_state).pathok.offset((lex_level - 1) as isize)
        && !(*_state).path_indexes.is_null()
        && *(*_state).array_cur_index.offset((lex_level - 1) as isize)
            == *(*_state).path_indexes.offset((lex_level - 1) as isize)
    {
        if lex_level < (*_state).npath {
            /* if not at end of path just mark path ok */
            *(*_state).pathok.offset(lex_level as isize) = true;
        } else {
            /* end of path, so we want this value */
            get_next = true;
        }
    }

    /* same logic as for objects */
    if get_next {
        (*_state).tresult = null_mut();
        (*_state).result_start = null();

        if (*_state).normalize_results && (*(*_state).lex).token_type == JSON_TOKEN_STRING {
            (*_state).next_scalar = true;
        } else {
            (*_state).result_start = (*(*_state).lex).token_start;
        }
    }

    JSON_SUCCESS
}

unsafe extern "C" fn get_array_element_end(state: *mut c_void, isnull: bool) -> JsonParseErrorType {
    let _state: *mut GetState = state as *mut GetState;
    let mut get_last: bool = false;
    let lex_level: c_int = (*(*_state).lex).lex_level;

    /* same tests as in get_array_element_start */
    if lex_level <= (*_state).npath
        && *(*_state).pathok.offset((lex_level - 1) as isize)
        && !(*_state).path_indexes.is_null()
        && *(*_state).array_cur_index.offset((lex_level - 1) as isize)
            == *(*_state).path_indexes.offset((lex_level - 1) as isize)
    {
        if lex_level < (*_state).npath {
            /* done with this element so reset pathok */
            *(*_state).pathok.offset(lex_level as isize) = false;
        } else {
            /* end of path, so we want this value */
            get_last = true;
        }
    }

    /* same logic as for objects */
    if get_last && !(*_state).result_start.is_null() {
        if isnull && (*_state).normalize_results {
            (*_state).tresult = null_mut();
        } else {
            let start: *const c_char = (*_state).result_start;
            /* the ptrdiff_t is converted to int by the initialization */
            let len: c_int = (*(*_state).lex).prev_token_terminator.offset_from(start) as c_int;

            (*_state).tresult = cstring_to_text_with_len(start, len);
        }

        (*_state).result_start = null();
    }

    JSON_SUCCESS
}

unsafe extern "C" fn get_scalar(
    state: *mut c_void,
    token: *mut c_char,
    tokentype: JsonTokenType,
) -> JsonParseErrorType {
    let _state: *mut GetState = state as *mut GetState;
    let lex_level: c_int = (*(*_state).lex).lex_level;

    /* Check for whole-object match */
    if lex_level == 0 && (*_state).npath == 0 {
        if (*_state).normalize_results && tokentype == JSON_TOKEN_STRING {
            /* we want the de-escaped string */
            (*_state).next_scalar = true;
        } else if (*_state).normalize_results && tokentype == JSON_TOKEN_NULL {
            (*_state).tresult = null_mut();
        } else {
            /*
             * This is a bit hokey: we will suppress whitespace after the
             * scalar token, but not whitespace before it.  Probably not worth
             * doing our own space-skipping to avoid that.
             */
            let start: *const c_char = (*(*_state).lex).input;
            /* the ptrdiff_t is converted to int by the initialization */
            let len: c_int = (*(*_state).lex).prev_token_terminator.offset_from(start) as c_int;

            (*_state).tresult = cstring_to_text_with_len(start, len);
        }
    }

    if (*_state).next_scalar {
        /* a de-escaped text value is wanted, so supply it */
        (*_state).tresult = cstring_to_text(token);
        /* make sure the next call to get_scalar doesn't overwrite it */
        (*_state).next_scalar = false;
    }

    JSON_SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_extract_path(fcinfo: FunctionCallInfo) -> Datum {
    get_jsonb_path_all(fcinfo, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_extract_path_text(fcinfo: FunctionCallInfo) -> Datum {
    get_jsonb_path_all(fcinfo, true)
}

unsafe fn get_jsonb_path_all(fcinfo: FunctionCallInfo, as_text: bool) -> Datum {
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let path: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 1);
    /* pathtext, pathnulls and npath are filled in by deconstruct_array_builtin() */
    let mut pathtext: *mut Datum = null_mut();
    let mut pathnulls: *mut bool = null_mut();
    /* set by jsonb_get_element() */
    let mut isnull: bool = false;
    let mut npath: c_int = 0;
    let res: Datum;

    /*
     * If the array contains any null elements, return NULL, on the grounds
     * that you'd have gotten NULL if any RHS value were NULL in a nested
     * series of applications of the -> operator.  (Note: because we also
     * return NULL for error cases such as no-such-field, this is true
     * regardless of the contents of the rest of the array.)
     */
    if array_contains_nulls(path) {
        PG_RETURN_NULL!(fcinfo);
    }

    deconstruct_array_builtin(
        path,
        TEXTOID as Oid,
        &raw mut pathtext,
        &raw mut pathnulls,
        &raw mut npath,
    );

    res = jsonb_get_element(jb, pathtext, npath, &raw mut isnull, as_text);

    if isnull {
        PG_RETURN_NULL!(fcinfo);
    } else {
        return res;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_get_element(
    jb: *mut Jsonb,
    path: *const Datum,
    npath: c_int,
    isnull: *mut bool,
    as_text: bool,
) -> Datum {
    pg_func!(jsonb_get_element);
    let mut container: *mut JsonbContainer = &raw mut (*jb).root;
    let mut jbvp: *mut JsonbValue = null_mut();
    let mut i: c_int;
    let mut have_object: bool = false;
    let mut have_array: bool = false;

    *isnull = false;

    /* Identify whether we have object, array, or scalar at top-level */
    if JB_ROOT_IS_OBJECT(jb) {
        have_object = true;
    } else if JB_ROOT_IS_ARRAY(jb) && !JB_ROOT_IS_SCALAR(jb) {
        have_array = true;
    } else {
        Assert!(JB_ROOT_IS_ARRAY(jb) && JB_ROOT_IS_SCALAR(jb));
        /* Extract the scalar value, if it is what we'll return */
        if npath <= 0 {
            jbvp = getIthJsonbValueFromContainer(container, 0);
        }
    }

    /*
     * If the array is empty, return the entire LHS object, on the grounds
     * that we should do zero field or element extractions.  For the
     * non-scalar case we can just hand back the object without much work. For
     * the scalar case, fall through and deal with the value below the loop.
     * (This inconsistency arises because there's no easy way to generate a
     * JsonbValue directly for root-level containers.)
     */
    if npath <= 0 && jbvp.is_null() {
        if as_text {
            /* VARSIZE() is a Size, converted to int by the call */
            return PointerGetDatum(cstring_to_text(JsonbToCString(
                null_mut(),
                container,
                VARSIZE(jb) as c_int,
            )));
        } else {
            /* not text mode - just hand back the jsonb */
            return PointerGetDatum(jb);
        }
    }

    i = 0;
    while i < npath {
        if have_object {
            let subscr: *mut text = DatumGetTextPP(*path.offset(i as isize));

            jbvp = getKeyJsonValueFromContainer(
                container,
                VARDATA_ANY(subscr),
                VARSIZE_ANY_EXHDR(subscr) as c_int,
                null_mut(),
            );
        } else if have_array {
            let lindex: c_int;
            let index: uint32;
            let indextext: *mut c_char = TextDatumGetCString(*path.offset(i as isize));
            /* set by strtoint() */
            let mut endptr: *mut c_char = null_mut();

            *errno() = 0;
            lindex = strtoint(indextext, &raw mut endptr, 10);
            if endptr == indextext || *endptr != b'\0' as c_char || *errno() != 0 {
                *isnull = true;
                return PointerGetDatum(null::<c_void>());
            }

            if lindex >= 0 {
                index = lindex as uint32;
            } else {
                /* Handle negative subscript */
                let nelements: uint32;

                /* Container must be array, but make sure */
                if !JsonContainerIsArray(container) {
                    elog!(ERROR, "not a jsonb array");
                }

                nelements = JsonContainerSize(container);

                /*
                 * -lindex is an int (not INT_MIN here), converted to uint32
                 * for the comparison
                 */
                if lindex == INT_MIN || (-lindex) as uint32 > nelements {
                    *isnull = true;
                    return PointerGetDatum(null::<c_void>());
                } else {
                    /* uint32 + int: computed in uint32 */
                    index = nelements.wrapping_add(lindex as uint32);
                }
            }

            jbvp = getIthJsonbValueFromContainer(container, index);
        } else {
            /* scalar, extraction yields a null */
            *isnull = true;
            return PointerGetDatum(null::<c_void>());
        }

        if jbvp.is_null() {
            *isnull = true;
            return PointerGetDatum(null::<c_void>());
        } else if i == npath - 1 {
            break;
        }

        if (*jbvp).type_ == jbvBinary {
            container = (*jbvp).val.binary.data;
            have_object = JsonContainerIsObject(container);
            have_array = JsonContainerIsArray(container);
            Assert!(!JsonContainerIsScalar(container));
        } else {
            Assert!(IsAJsonbScalar(jbvp));
            have_object = false;
            have_array = false;
        }
        i += 1;
    }

    if as_text {
        if (*jbvp).type_ == jbvNull {
            *isnull = true;
            return PointerGetDatum(null::<c_void>());
        }

        return PointerGetDatum(JsonbValueAsText(jbvp));
    } else {
        let res: *mut Jsonb = JsonbValueToJsonb(jbvp);

        /* not text mode - just hand back the jsonb */
        return PointerGetDatum(res);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_set_element(
    jb: *mut Jsonb,
    path: *const Datum,
    path_len: c_int,
    newval: *mut JsonbValue,
) -> Datum {
    let mut state: JsonbInState = zeroed();
    let mut it: *mut JsonbIterator;
    let path_nulls: *mut bool = palloc0_array::<bool>(path_len as Size);

    if (*newval).type_ == jbvArray && (*newval).val.array.rawScalar {
        *newval = *(*newval).val.array.elems.offset(0);
    }

    it = JsonbIteratorInit(&raw mut (*jb).root);

    setPath(
        &raw mut it,
        path,
        path_nulls,
        path_len,
        &raw mut state,
        0,
        newval,
        JB_PATH_CREATE | JB_PATH_FILL_GAPS | JB_PATH_CONSISTENT_POSITION,
    );

    pfree(path_nulls as *mut c_void);

    PointerGetDatum(JsonbValueToJsonb(state.result))
}

unsafe fn push_null_elements(ps: *mut JsonbInState, mut num: c_int) {
    /* only the type is set, as in the C */
    let mut null: JsonbValue = zeroed();

    null.type_ = jbvNull;

    /* num is not read after the loop */
    while num > 0 {
        num -= 1;
        pushJsonbValue(ps, WJB_ELEM, &raw mut null);
    }
}

/*
 * Prepare a new structure containing nested empty objects and arrays
 * corresponding to the specified path, and assign a new value at the end of
 * this path. E.g. the path [a][0][b] with the new value 1 will produce the
 * structure {a: [{b: 1}]}.
 *
 * Caller is responsible to make sure such path does not exist yet.
 */
unsafe fn push_path(
    st: *mut JsonbInState,
    level: c_int,
    path_elems: *const Datum,
    path_nulls: *const bool,
    path_len: c_int,
    newval: *mut JsonbValue,
) {
    /*
     * tpath contains expected type of an empty jsonb created at each level
     * higher or equal to the current one, either jbvObject or jbvArray. Since
     * it contains only information about path slice from level to the end,
     * the access index must be normalized by level.
     */
    let tpath: *mut jbvType = palloc0_array::<jbvType>(path_len.wrapping_sub(level) as Size);
    /* uninitialized in the C; every field read is set first */
    let mut newkey: JsonbValue = zeroed();

    /*
     * Create first part of the chain with beginning tokens. For the current
     * level WJB_BEGIN_OBJECT/WJB_BEGIN_ARRAY was already created, so start
     * with the next one.
     */
    {
        let mut i: c_int = level + 1;
        while i < path_len {
            let c: *mut c_char;
            /* set by strtoint() */
            let mut badp: *mut c_char = null_mut();
            let lindex: c_int;

            if *path_nulls.offset(i as isize) {
                break;
            }

            /*
             * Try to convert to an integer to find out the expected type, object
             * or array.
             */
            c = TextDatumGetCString(*path_elems.offset(i as isize));
            *errno() = 0;
            lindex = strtoint(c, &raw mut badp, 10);
            if badp == c || *badp != b'\0' as c_char || *errno() != 0 {
                /* text, an object is expected */
                newkey.type_ = jbvString;
                newkey.val.string.val = c;
                /* size_t converted to int by the assignment */
                newkey.val.string.len = strlen(c) as c_int;

                pushJsonbValue(st, WJB_BEGIN_OBJECT, null_mut());
                pushJsonbValue(st, WJB_KEY, &raw mut newkey);

                *tpath.offset((i - level) as isize) = jbvObject;
            } else {
                /* integer, an array is expected */
                pushJsonbValue(st, WJB_BEGIN_ARRAY, null_mut());

                push_null_elements(st, lindex);

                *tpath.offset((i - level) as isize) = jbvArray;
            }
            i += 1;
        }
    }

    /* Insert an actual value for either an object or array */
    if *tpath.offset(((path_len - level) - 1) as isize) == jbvArray {
        pushJsonbValue(st, WJB_ELEM, newval);
    } else {
        pushJsonbValue(st, WJB_VALUE, newval);
    }

    /*
     * Close everything up to the last but one level. The last one will be
     * closed outside of this function.
     */
    {
        let mut i: c_int = path_len - 1;
        while i > level {
            if *path_nulls.offset(i as isize) {
                break;
            }

            if *tpath.offset((i - level) as isize) == jbvObject {
                pushJsonbValue(st, WJB_END_OBJECT, null_mut());
            } else {
                pushJsonbValue(st, WJB_END_ARRAY, null_mut());
            }
            i -= 1;
        }
    }
}

/*
 * Return the text representation of the given JsonbValue.
 */
unsafe fn JsonbValueAsText(v: *mut JsonbValue) -> *mut text {
    pg_func!(JsonbValueAsText);
    match (*v).type_ {
        jbvNull => {
            return null_mut();
        }

        jbvBool => {
            return if (*v).val.boolean {
                cstring_to_text_with_len(c"true".as_ptr(), 4)
            } else {
                cstring_to_text_with_len(c"false".as_ptr(), 5)
            };
        }

        jbvString => {
            return cstring_to_text_with_len((*v).val.string.val, (*v).val.string.len);
        }

        jbvNumeric => {
            let cstr: Datum;

            cstr = DirectFunctionCall1(numeric_out, PointerGetDatum((*v).val.numeric));

            return cstring_to_text(DatumGetCString(cstr));
        }

        jbvBinary => {
            let mut jtext = MaybeUninit::<StringInfoData>::uninit();

            initStringInfo(jtext.as_mut_ptr());
            let _ = JsonbToCString(
                jtext.as_mut_ptr(),
                (*v).val.binary.data,
                (*v).val.binary.len,
            );

            return cstring_to_text_with_len((*jtext.as_ptr()).data, (*jtext.as_ptr()).len);
        }

        _ => {
            elog!(ERROR, "unrecognized jsonb type: %d", (*v).type_ as c_int);
        }
    }
}

/*
 * SQL function json_array_length(json) -> int
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_array_length(fcinfo: FunctionCallInfo) -> Datum {
    let json: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let state: *mut AlenState;
    let mut lex = MaybeUninit::<JsonLexContext>::uninit();
    let sem: *mut JsonSemAction;

    state = palloc0_object::<AlenState>();
    (*state).lex = makeJsonLexContext(lex.as_mut_ptr(), json, false);
    /* palloc0 does this for us */
    /*
     * #if 0
     * state->count = 0;
     * #endif
     */

    sem = palloc0_object::<JsonSemAction>();
    (*sem).semstate = state as *mut c_void;
    (*sem).object_start = Some(alen_object_start);
    (*sem).scalar = Some(alen_scalar);
    (*sem).array_element_start = Some(alen_array_element_start);

    pg_parse_json_or_ereport((*state).lex, sem);

    Int32GetDatum((*state).count)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_array_length(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(jsonb_array_length);
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);

    if JB_ROOT_IS_SCALAR(jb) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot get array length of a scalar")
        );
    } else if !JB_ROOT_IS_ARRAY(jb) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot get array length of a non-array")
        );
    }

    /* the uint32 count is converted to int32 by the call */
    Int32GetDatum(JB_ROOT_COUNT(jb) as int32)
}

/*
 * These next two checks ensure that the json is an array (since it can't be
 * a scalar or an object).
 */

unsafe extern "C" fn alen_object_start(state: *mut c_void) -> JsonParseErrorType {
    pg_func!(alen_object_start);
    let _state: *mut AlenState = state as *mut AlenState;

    /* json structure check */
    if (*(*_state).lex).lex_level == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot get array length of a non-array")
        );
    }

    JSON_SUCCESS
}

unsafe extern "C" fn alen_scalar(
    state: *mut c_void,
    token: *mut c_char,
    tokentype: JsonTokenType,
) -> JsonParseErrorType {
    pg_func!(alen_scalar);
    let _ = (token, tokentype);
    let _state: *mut AlenState = state as *mut AlenState;

    /* json structure check */
    if (*(*_state).lex).lex_level == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot get array length of a scalar")
        );
    }

    JSON_SUCCESS
}

unsafe extern "C" fn alen_array_element_start(
    state: *mut c_void,
    isnull: bool,
) -> JsonParseErrorType {
    let _ = isnull;
    let _state: *mut AlenState = state as *mut AlenState;

    /* just count up all the level 1 elements */
    if (*(*_state).lex).lex_level == 1 {
        (*_state).count = (*_state).count.wrapping_add(1);
    }

    JSON_SUCCESS
}

/*
 * SQL function json_each and json_each_text
 *
 * decompose a json object into key value pairs.
 *
 * Unlike json_object_keys() these SRFs operate in materialize mode,
 * stashing results into a Tuplestore object as they go.
 * The construction of tuples is done using a temporary memory context
 * that is cleared out after each tuple is built.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_each(fcinfo: FunctionCallInfo) -> Datum {
    each_worker(fcinfo, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_each(fcinfo: FunctionCallInfo) -> Datum {
    each_worker_jsonb(fcinfo, c"jsonb_each".as_ptr(), false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_each_text(fcinfo: FunctionCallInfo) -> Datum {
    each_worker(fcinfo, true)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_each_text(fcinfo: FunctionCallInfo) -> Datum {
    each_worker_jsonb(fcinfo, c"jsonb_each_text".as_ptr(), true)
}

unsafe fn each_worker_jsonb(
    fcinfo: FunctionCallInfo,
    funcname: *const c_char,
    as_text: bool,
) -> Datum {
    pg_func!(each_worker_jsonb);
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let rsi: *mut ReturnSetInfo;
    let mut old_cxt: MemoryContext;
    let tmp_cxt: MemoryContext;
    let mut skipNested: bool = false;
    let mut it: *mut JsonbIterator;
    let mut v = MaybeUninit::<JsonbValue>::uninit();
    let mut r: JsonbIteratorToken;

    if !JB_ROOT_IS_OBJECT(jb) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot call %s on a non-object", funcname)
        );
    }

    rsi = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    InitMaterializedSRF(fcinfo, MAT_SRF_BLESS as uint32);

    tmp_cxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"jsonb_each temporary cxt",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    it = JsonbIteratorInit(&raw mut (*jb).root);

    loop {
        r = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), skipNested);
        if r == WJB_DONE {
            break;
        }

        skipNested = true;

        if r == WJB_KEY {
            let key: *mut text;
            /* uninitialized in the C; both elements are set below */
            let mut values: [Datum; 2] = [0; 2];
            let mut nulls: [bool; 2] = [false, false];

            /* Use the tmp context so we can clean up after each tuple is done */
            old_cxt = MemoryContextSwitchTo(tmp_cxt);

            key = cstring_to_text_with_len(
                (*v.as_ptr()).val.string.val,
                (*v.as_ptr()).val.string.len,
            );

            /*
             * The next thing the iterator fetches should be the value, no
             * matter what shape it is.
             */
            r = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), skipNested);
            Assert!(r != WJB_DONE);

            values[0] = PointerGetDatum(key);

            if as_text {
                if (*v.as_ptr()).type_ == jbvNull {
                    /* a json null is an sql null in text mode */
                    nulls[1] = true;
                    values[1] = 0 as Datum;
                } else {
                    values[1] = PointerGetDatum(JsonbValueAsText(v.as_mut_ptr()));
                }
            } else {
                /* Not in text mode, just return the Jsonb */
                let val: *mut Jsonb = JsonbValueToJsonb(v.as_mut_ptr());

                values[1] = PointerGetDatum(val);
            }

            tuplestore_putvalues(
                (*rsi).setResult,
                (*rsi).setDesc,
                values.as_ptr(),
                nulls.as_ptr(),
            );

            /* clean up and switch back */
            MemoryContextSwitchTo(old_cxt);
            MemoryContextReset(tmp_cxt);
        }
    }

    MemoryContextDelete(tmp_cxt);

    PG_RETURN_NULL!(fcinfo);
}

unsafe fn each_worker(fcinfo: FunctionCallInfo, as_text: bool) -> Datum {
    let json: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let mut lex = MaybeUninit::<JsonLexContext>::uninit();
    let sem: *mut JsonSemAction;
    let rsi: *mut ReturnSetInfo;
    let state: *mut EachState;

    state = palloc0_object::<EachState>();
    sem = palloc0_object::<JsonSemAction>();

    rsi = (*fcinfo).resultinfo as *mut ReturnSetInfo;

    InitMaterializedSRF(fcinfo, MAT_SRF_BLESS as uint32);
    (*state).tuple_store = (*rsi).setResult;
    (*state).ret_tdesc = (*rsi).setDesc;

    (*sem).semstate = state as *mut c_void;
    (*sem).array_start = Some(each_array_start);
    (*sem).scalar = Some(each_scalar);
    (*sem).object_field_start = Some(each_object_field_start);
    (*sem).object_field_end = Some(each_object_field_end);

    (*state).normalize_results = as_text;
    (*state).next_scalar = false;
    (*state).lex = makeJsonLexContext(lex.as_mut_ptr(), json, true);
    (*state).tmp_cxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"json_each temporary cxt",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    pg_parse_json_or_ereport(lex.as_mut_ptr(), sem);

    MemoryContextDelete((*state).tmp_cxt);
    freeJsonLexContext(lex.as_mut_ptr());

    PG_RETURN_NULL!(fcinfo);
}

unsafe extern "C" fn each_object_field_start(
    state: *mut c_void,
    fname: *mut c_char,
    isnull: bool,
) -> JsonParseErrorType {
    let _ = (fname, isnull);
    let _state: *mut EachState = state as *mut EachState;

    /* save a pointer to where the value starts */
    if (*(*_state).lex).lex_level == 1 {
        /*
         * next_scalar will be reset in the object_field_end handler, and
         * since we know the value is a scalar there is no danger of it being
         * on while recursing down the tree.
         */
        if (*_state).normalize_results && (*(*_state).lex).token_type == JSON_TOKEN_STRING {
            (*_state).next_scalar = true;
        } else {
            (*_state).result_start = (*(*_state).lex).token_start;
        }
    }

    JSON_SUCCESS
}

unsafe extern "C" fn each_object_field_end(
    state: *mut c_void,
    fname: *mut c_char,
    isnull: bool,
) -> JsonParseErrorType {
    let _state: *mut EachState = state as *mut EachState;
    let old_cxt: MemoryContext;
    let len: c_int;
    let val: *mut text;
    let tuple: HeapTuple;
    /* uninitialized in the C; both elements are set below */
    let mut values: [Datum; 2] = [0; 2];
    let mut nulls: [bool; 2] = [false, false];

    /* skip over nested objects */
    if (*(*_state).lex).lex_level != 1 {
        return JSON_SUCCESS;
    }

    /* use the tmp context so we can clean up after each tuple is done */
    old_cxt = MemoryContextSwitchTo((*_state).tmp_cxt);

    values[0] = CStringGetTextDatum(fname);

    if isnull && (*_state).normalize_results {
        nulls[1] = true;
        values[1] = 0 as Datum;
    } else if (*_state).next_scalar {
        values[1] = CStringGetTextDatum((*_state).normalized_scalar);
        (*_state).next_scalar = false;
    } else {
        /* the ptrdiff_t is converted to int by the assignment */
        len = (*(*_state).lex)
            .prev_token_terminator
            .offset_from((*_state).result_start) as c_int;
        val = cstring_to_text_with_len((*_state).result_start, len);
        values[1] = PointerGetDatum(val);
    }

    tuple = heap_form_tuple((*_state).ret_tdesc, values.as_ptr(), nulls.as_ptr());

    tuplestore_puttuple((*_state).tuple_store, tuple);

    /* clean up and switch back */
    MemoryContextSwitchTo(old_cxt);
    MemoryContextReset((*_state).tmp_cxt);

    JSON_SUCCESS
}

unsafe extern "C" fn each_array_start(state: *mut c_void) -> JsonParseErrorType {
    pg_func!(each_array_start);
    let _state: *mut EachState = state as *mut EachState;

    /* json structure check */
    if (*(*_state).lex).lex_level == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot deconstruct an array as an object")
        );
    }

    JSON_SUCCESS
}

unsafe extern "C" fn each_scalar(
    state: *mut c_void,
    token: *mut c_char,
    tokentype: JsonTokenType,
) -> JsonParseErrorType {
    pg_func!(each_scalar);
    let _ = tokentype;
    let _state: *mut EachState = state as *mut EachState;

    /* json structure check */
    if (*(*_state).lex).lex_level == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot deconstruct a scalar")
        );
    }

    /* supply de-escaped value if required */
    if (*_state).next_scalar {
        (*_state).normalized_scalar = token;
    }

    JSON_SUCCESS
}

/*
 * SQL functions json_array_elements and json_array_elements_text
 *
 * get the elements from a json array
 *
 * a lot of this processing is similar to the json_each* functions
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_array_elements(fcinfo: FunctionCallInfo) -> Datum {
    elements_worker_jsonb(fcinfo, c"jsonb_array_elements".as_ptr(), false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_array_elements_text(fcinfo: FunctionCallInfo) -> Datum {
    elements_worker_jsonb(fcinfo, c"jsonb_array_elements_text".as_ptr(), true)
}

unsafe fn elements_worker_jsonb(
    fcinfo: FunctionCallInfo,
    funcname: *const c_char,
    as_text: bool,
) -> Datum {
    pg_func!(elements_worker_jsonb);
    let _ = funcname;
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let rsi: *mut ReturnSetInfo;
    let mut old_cxt: MemoryContext;
    let tmp_cxt: MemoryContext;
    let mut skipNested: bool = false;
    let mut it: *mut JsonbIterator;
    let mut v = MaybeUninit::<JsonbValue>::uninit();
    let mut r: JsonbIteratorToken;

    if JB_ROOT_IS_SCALAR(jb) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot extract elements from a scalar")
        );
    } else if !JB_ROOT_IS_ARRAY(jb) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot extract elements from an object")
        );
    }

    rsi = (*fcinfo).resultinfo as *mut ReturnSetInfo;

    InitMaterializedSRF(
        fcinfo,
        (MAT_SRF_USE_EXPECTED_DESC | MAT_SRF_BLESS) as uint32,
    );

    tmp_cxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"jsonb_array_elements temporary cxt",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    it = JsonbIteratorInit(&raw mut (*jb).root);

    loop {
        r = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), skipNested);
        if r == WJB_DONE {
            break;
        }

        skipNested = true;

        if r == WJB_ELEM {
            /* uninitialized in the C; the element is set below */
            let mut values: [Datum; 1] = [0; 1];
            let mut nulls: [bool; 1] = [false];

            /* use the tmp context so we can clean up after each tuple is done */
            old_cxt = MemoryContextSwitchTo(tmp_cxt);

            if as_text {
                if (*v.as_ptr()).type_ == jbvNull {
                    /* a json null is an sql null in text mode */
                    nulls[0] = true;
                    values[0] = 0 as Datum;
                } else {
                    values[0] = PointerGetDatum(JsonbValueAsText(v.as_mut_ptr()));
                }
            } else {
                /* Not in text mode, just return the Jsonb */
                let val: *mut Jsonb = JsonbValueToJsonb(v.as_mut_ptr());

                values[0] = PointerGetDatum(val);
            }

            tuplestore_putvalues(
                (*rsi).setResult,
                (*rsi).setDesc,
                values.as_ptr(),
                nulls.as_ptr(),
            );

            /* clean up and switch back */
            MemoryContextSwitchTo(old_cxt);
            MemoryContextReset(tmp_cxt);
        }
    }

    MemoryContextDelete(tmp_cxt);

    PG_RETURN_NULL!(fcinfo);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_array_elements(fcinfo: FunctionCallInfo) -> Datum {
    elements_worker(fcinfo, c"json_array_elements".as_ptr(), false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_array_elements_text(fcinfo: FunctionCallInfo) -> Datum {
    elements_worker(fcinfo, c"json_array_elements_text".as_ptr(), true)
}

unsafe fn elements_worker(
    fcinfo: FunctionCallInfo,
    funcname: *const c_char,
    as_text: bool,
) -> Datum {
    let json: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let mut lex = MaybeUninit::<JsonLexContext>::uninit();
    let sem: *mut JsonSemAction;
    let rsi: *mut ReturnSetInfo;
    let state: *mut ElementsState;

    /* elements only needs escaped strings when as_text */
    makeJsonLexContext(lex.as_mut_ptr(), json, as_text);

    state = palloc0_object::<ElementsState>();
    sem = palloc0_object::<JsonSemAction>();

    InitMaterializedSRF(
        fcinfo,
        (MAT_SRF_USE_EXPECTED_DESC | MAT_SRF_BLESS) as uint32,
    );
    rsi = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    (*state).tuple_store = (*rsi).setResult;
    (*state).ret_tdesc = (*rsi).setDesc;

    (*sem).semstate = state as *mut c_void;
    (*sem).object_start = Some(elements_object_start);
    (*sem).scalar = Some(elements_scalar);
    (*sem).array_element_start = Some(elements_array_element_start);
    (*sem).array_element_end = Some(elements_array_element_end);

    (*state).function_name = funcname;
    (*state).normalize_results = as_text;
    (*state).next_scalar = false;
    (*state).lex = lex.as_mut_ptr();
    (*state).tmp_cxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"json_array_elements temporary cxt",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    pg_parse_json_or_ereport(lex.as_mut_ptr(), sem);

    MemoryContextDelete((*state).tmp_cxt);
    freeJsonLexContext(lex.as_mut_ptr());

    PG_RETURN_NULL!(fcinfo);
}

unsafe extern "C" fn elements_array_element_start(
    state: *mut c_void,
    isnull: bool,
) -> JsonParseErrorType {
    let _ = isnull;
    let _state: *mut ElementsState = state as *mut ElementsState;

    /* save a pointer to where the value starts */
    if (*(*_state).lex).lex_level == 1 {
        /*
         * next_scalar will be reset in the array_element_end handler, and
         * since we know the value is a scalar there is no danger of it being
         * on while recursing down the tree.
         */
        if (*_state).normalize_results && (*(*_state).lex).token_type == JSON_TOKEN_STRING {
            (*_state).next_scalar = true;
        } else {
            (*_state).result_start = (*(*_state).lex).token_start;
        }
    }

    JSON_SUCCESS
}

unsafe extern "C" fn elements_array_element_end(
    state: *mut c_void,
    isnull: bool,
) -> JsonParseErrorType {
    let _state: *mut ElementsState = state as *mut ElementsState;
    let old_cxt: MemoryContext;
    let len: c_int;
    let val: *mut text;
    let tuple: HeapTuple;
    /* uninitialized in the C; the element is set below */
    let mut values: [Datum; 1] = [0; 1];
    let mut nulls: [bool; 1] = [false];

    /* skip over nested objects */
    if (*(*_state).lex).lex_level != 1 {
        return JSON_SUCCESS;
    }

    /* use the tmp context so we can clean up after each tuple is done */
    old_cxt = MemoryContextSwitchTo((*_state).tmp_cxt);

    if isnull && (*_state).normalize_results {
        nulls[0] = true;
        values[0] = 0 as Datum;
    } else if (*_state).next_scalar {
        values[0] = CStringGetTextDatum((*_state).normalized_scalar);
        (*_state).next_scalar = false;
    } else {
        /* the ptrdiff_t is converted to int by the assignment */
        len = (*(*_state).lex)
            .prev_token_terminator
            .offset_from((*_state).result_start) as c_int;
        val = cstring_to_text_with_len((*_state).result_start, len);
        values[0] = PointerGetDatum(val);
    }

    tuple = heap_form_tuple((*_state).ret_tdesc, values.as_ptr(), nulls.as_ptr());

    tuplestore_puttuple((*_state).tuple_store, tuple);

    /* clean up and switch back */
    MemoryContextSwitchTo(old_cxt);
    MemoryContextReset((*_state).tmp_cxt);

    JSON_SUCCESS
}

unsafe extern "C" fn elements_object_start(state: *mut c_void) -> JsonParseErrorType {
    pg_func!(elements_object_start);
    let _state: *mut ElementsState = state as *mut ElementsState;

    /* json structure check */
    if (*(*_state).lex).lex_level == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot call %s on a non-array", (*_state).function_name)
        );
    }

    JSON_SUCCESS
}

unsafe extern "C" fn elements_scalar(
    state: *mut c_void,
    token: *mut c_char,
    tokentype: JsonTokenType,
) -> JsonParseErrorType {
    pg_func!(elements_scalar);
    let _ = tokentype;
    let _state: *mut ElementsState = state as *mut ElementsState;

    /* json structure check */
    if (*(*_state).lex).lex_level == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot call %s on a scalar", (*_state).function_name)
        );
    }

    /* supply de-escaped value if required */
    if (*_state).next_scalar {
        (*_state).normalized_scalar = token;
    }

    JSON_SUCCESS
}

/*
 * SQL function json_populate_record
 *
 * set fields in a record from the argument json
 *
 * Code adapted shamelessly from hstore's populate_record
 * which is in turn partly adapted from record_out.
 *
 * The json is decomposed into a hash table, in which each
 * field in the record is then looked up by name. For jsonb
 * we fetch the values direct from the object.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_populate_record(fcinfo: FunctionCallInfo) -> Datum {
    populate_record_worker(
        fcinfo,
        c"jsonb_populate_record".as_ptr(),
        false,
        true,
        null_mut(),
    )
}

/*
 * SQL function that can be used for testing json_populate_record().
 *
 * Returns false if json_populate_record() encounters an error for the
 * provided input JSON object, true otherwise.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_populate_record_valid(fcinfo: FunctionCallInfo) -> Datum {
    /* ErrorSaveContext escontext = {T_ErrorSaveContext}; the rest is zeroed */
    let mut escontext: ErrorSaveContext = ErrorSaveContext {
        type_: T_ErrorSaveContext,
        error_occurred: false,
        details_wanted: false,
        error_data: null_mut(),
    };

    let _ = populate_record_worker(
        fcinfo,
        c"jsonb_populate_record".as_ptr(),
        false,
        true,
        &raw mut escontext as *mut Node,
    );

    BoolGetDatum(!escontext.error_occurred)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_to_record(fcinfo: FunctionCallInfo) -> Datum {
    populate_record_worker(
        fcinfo,
        c"jsonb_to_record".as_ptr(),
        false,
        false,
        null_mut(),
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_populate_record(fcinfo: FunctionCallInfo) -> Datum {
    populate_record_worker(
        fcinfo,
        c"json_populate_record".as_ptr(),
        true,
        true,
        null_mut(),
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_to_record(fcinfo: FunctionCallInfo) -> Datum {
    populate_record_worker(fcinfo, c"json_to_record".as_ptr(), true, false, null_mut())
}

/* helper function for diagnostics */
unsafe fn populate_array_report_expected_array(ctx: *mut PopulateArrayContext, ndim: c_int) {
    pg_func!(populate_array_report_expected_array);
    if ndim <= 0 {
        if !(*ctx).colname.is_null() {
            errsave!(
                (*ctx).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("expected JSON array"),
                errhint!("See the value of key \"%s\".", (*ctx).colname)
            );
        } else {
            errsave!(
                (*ctx).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("expected JSON array")
            );
        }
        /* return; (the end of the function) */
    } else {
        let mut indices = MaybeUninit::<StringInfoData>::uninit();
        let mut i: c_int;

        initStringInfo(indices.as_mut_ptr());

        Assert!((*ctx).ndims > 0 && ndim < (*ctx).ndims);

        i = 0;
        while i < ndim {
            appendStringInfo!(
                indices.as_mut_ptr(),
                "[%d]",
                *(*ctx).sizes.offset(i as isize)
            );
            i += 1;
        }

        if !(*ctx).colname.is_null() {
            errsave!(
                (*ctx).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("expected JSON array"),
                errhint!(
                    "See the array element %s of key \"%s\".",
                    (*indices.as_ptr()).data,
                    (*ctx).colname
                )
            );
        } else {
            errsave!(
                (*ctx).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("expected JSON array"),
                errhint!("See the array element %s.", (*indices.as_ptr()).data)
            );
        }
        /* return; (the end of the function) */
    }
}

/*
 * Validate and set ndims for populating an array with some
 * populate_array_*() function.
 *
 * Returns false if the input (ndims) is erroneous.
 */
unsafe fn populate_array_assign_ndims(ctx: *mut PopulateArrayContext, ndims: c_int) -> bool {
    let mut i: c_int;

    Assert!((*ctx).ndims <= 0);

    if ndims <= 0 {
        populate_array_report_expected_array(ctx, ndims);
        /* Getting here means the error was reported softly. */
        Assert!(SOFT_ERROR_OCCURRED((*ctx).escontext));
        return false;
    }

    (*ctx).ndims = ndims;
    (*ctx).dims = palloc_array::<c_int>(ndims as Size);
    (*ctx).sizes = palloc0_array::<c_int>(ndims as Size);

    i = 0;
    while i < ndims {
        *(*ctx).dims.offset(i as isize) = -1; /* dimensions are unknown yet */
        i += 1;
    }

    true
}

/*
 * Check the populated subarray dimension
 *
 * Returns false if the input (ndims) is erroneous.
 */
unsafe fn populate_array_check_dimension(ctx: *mut PopulateArrayContext, ndim: c_int) -> bool {
    pg_func!(populate_array_check_dimension);
    let dim: c_int = *(*ctx).sizes.offset(ndim as isize); /* current dimension counter */

    if *(*ctx).dims.offset(ndim as isize) == -1 {
        *(*ctx).dims.offset(ndim as isize) = dim; /* assign dimension if not yet known */
    } else if *(*ctx).dims.offset(ndim as isize) != dim {
        ereturn!(
            (*ctx).escontext,
            false,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("malformed JSON array"),
            errdetail!("Multidimensional arrays must have sub-arrays with matching dimensions.")
        );
    }

    /* reset the current array dimension size counter */
    *(*ctx).sizes.offset(ndim as isize) = 0;

    /* increment the parent dimension counter if it is a nested sub-array */
    if ndim > 0 {
        let p: *mut c_int = (*ctx).sizes.offset((ndim - 1) as isize);
        *p = (*p).wrapping_add(1);
    }

    true
}

/*
 * Returns true if the array element value was successfully extracted from jsv
 * and added to ctx->astate.  False if an error occurred when doing so.
 */
unsafe fn populate_array_element(
    ctx: *mut PopulateArrayContext,
    ndim: c_int,
    jsv: *mut JsValue,
) -> bool {
    let element: Datum;
    /* set by populate_record_field() */
    let mut element_isnull: bool = false;

    /* populate the array element */
    element = populate_record_field(
        (*(*ctx).aio).element_info,
        (*(*ctx).aio).element_type,
        (*(*ctx).aio).element_typmod,
        null(),
        (*ctx).mcxt,
        PointerGetDatum(null::<c_void>()),
        jsv,
        &raw mut element_isnull,
        (*ctx).escontext,
        false,
    );
    /* Nothing to do on an error. */
    if SOFT_ERROR_OCCURRED((*ctx).escontext) {
        return false;
    }

    accumArrayResult(
        (*ctx).astate,
        element,
        element_isnull,
        (*(*ctx).aio).element_type,
        (*ctx).acxt,
    );

    Assert!(ndim > 0);
    /* increment current dimension counter */
    let p: *mut c_int = (*ctx).sizes.offset((ndim - 1) as isize);
    *p = (*p).wrapping_add(1);

    true
}

/* json object start handler for populate_array_json() */
unsafe extern "C" fn populate_array_object_start(_state: *mut c_void) -> JsonParseErrorType {
    let state: *mut PopulateArrayState = _state as *mut PopulateArrayState;
    let ndim: c_int = (*(*state).lex).lex_level;

    if (*(*state).ctx).ndims <= 0 {
        if !populate_array_assign_ndims((*state).ctx, ndim) {
            return JSON_SEM_ACTION_FAILED;
        }
    } else if ndim < (*(*state).ctx).ndims {
        populate_array_report_expected_array((*state).ctx, ndim);
        /* Getting here means the error was reported softly. */
        Assert!(SOFT_ERROR_OCCURRED((*(*state).ctx).escontext));
        return JSON_SEM_ACTION_FAILED;
    }

    JSON_SUCCESS
}

/* json array end handler for populate_array_json() */
unsafe extern "C" fn populate_array_array_end(_state: *mut c_void) -> JsonParseErrorType {
    let state: *mut PopulateArrayState = _state as *mut PopulateArrayState;
    let ctx: *mut PopulateArrayContext = (*state).ctx;
    let ndim: c_int = (*(*state).lex).lex_level;

    if (*ctx).ndims <= 0 && !populate_array_assign_ndims(ctx, ndim + 1) {
        return JSON_SEM_ACTION_FAILED;
    }

    if ndim < (*ctx).ndims {
        /* Report if an error occurred. */
        if !populate_array_check_dimension(ctx, ndim) {
            return JSON_SEM_ACTION_FAILED;
        }
    }

    JSON_SUCCESS
}

/* json array element start handler for populate_array_json() */
unsafe extern "C" fn populate_array_element_start(
    _state: *mut c_void,
    isnull: bool,
) -> JsonParseErrorType {
    let _ = isnull;
    let state: *mut PopulateArrayState = _state as *mut PopulateArrayState;
    let ndim: c_int = (*(*state).lex).lex_level;

    if (*(*state).ctx).ndims <= 0 || ndim == (*(*state).ctx).ndims {
        /* remember current array element start */
        (*state).element_start = (*(*state).lex).token_start;
        (*state).element_type = (*(*state).lex).token_type;
        (*state).element_scalar = null_mut();
    }

    JSON_SUCCESS
}

/* json array element end handler for populate_array_json() */
unsafe extern "C" fn populate_array_element_end(
    _state: *mut c_void,
    isnull: bool,
) -> JsonParseErrorType {
    let state: *mut PopulateArrayState = _state as *mut PopulateArrayState;
    let ctx: *mut PopulateArrayContext = (*state).ctx;
    let ndim: c_int = (*(*state).lex).lex_level;

    Assert!((*ctx).ndims > 0);

    if ndim == (*ctx).ndims {
        let mut jsv = MaybeUninit::<JsValue>::uninit();
        let jsvp: *mut JsValue = jsv.as_mut_ptr();

        (*jsvp).is_json = true;
        (*jsvp).val.json.type_ = (*state).element_type;

        if isnull {
            Assert!((*jsvp).val.json.type_ == JSON_TOKEN_NULL);
            (*jsvp).val.json.str = null();
            (*jsvp).val.json.len = 0;
        } else if !(*state).element_scalar.is_null() {
            (*jsvp).val.json.str = (*state).element_scalar;
            (*jsvp).val.json.len = -1; /* null-terminated */
        } else {
            (*jsvp).val.json.str = (*state).element_start;
            /* ptrdiff_t * size_t: computed in size_t, converted to int */
            (*jsvp).val.json.len = ((*(*state).lex)
                .prev_token_terminator
                .offset_from((*state).element_start) as Size)
                .wrapping_mul(size_of::<c_char>()) as c_int;
        }

        /* Report if an error occurred. */
        if !populate_array_element(ctx, ndim, jsvp) {
            return JSON_SEM_ACTION_FAILED;
        }
    }

    JSON_SUCCESS
}

/* json scalar handler for populate_array_json() */
unsafe extern "C" fn populate_array_scalar(
    _state: *mut c_void,
    token: *mut c_char,
    tokentype: JsonTokenType,
) -> JsonParseErrorType {
    let _ = tokentype;
    let state: *mut PopulateArrayState = _state as *mut PopulateArrayState;
    let ctx: *mut PopulateArrayContext = (*state).ctx;
    let ndim: c_int = (*(*state).lex).lex_level;

    if (*ctx).ndims <= 0 {
        if !populate_array_assign_ndims(ctx, ndim) {
            return JSON_SEM_ACTION_FAILED;
        }
    } else if ndim < (*ctx).ndims {
        populate_array_report_expected_array(ctx, ndim);
        /* Getting here means the error was reported softly. */
        Assert!(SOFT_ERROR_OCCURRED((*ctx).escontext));
        return JSON_SEM_ACTION_FAILED;
    }

    if ndim == (*ctx).ndims {
        /* remember the scalar element token */
        (*state).element_scalar = token;
        /* element_type must already be set in populate_array_element_start() */
        Assert!((*state).element_type == tokentype);
    }

    JSON_SUCCESS
}

/*
 * Parse a json array and populate array
 *
 * Returns false if an error occurs when parsing.
 */
unsafe fn populate_array_json(
    ctx: *mut PopulateArrayContext,
    json: *const c_char,
    len: c_int,
) -> bool {
    let mut state = MaybeUninit::<PopulateArrayState>::uninit();
    let mut sem = MaybeUninit::<JsonSemAction>::uninit();
    let statep: *mut PopulateArrayState = state.as_mut_ptr();
    let semp: *mut JsonSemAction = sem.as_mut_ptr();

    /* the int is converted to size_t by the call */
    (*statep).lex =
        makeJsonLexContextCstringLen(null_mut(), json, len as usize, GetDatabaseEncoding(), true);
    (*statep).ctx = ctx;

    memset(semp as *mut c_void, 0, size_of::<JsonSemAction>());
    (*semp).semstate = statep as *mut c_void;
    (*semp).object_start = Some(populate_array_object_start);
    (*semp).array_end = Some(populate_array_array_end);
    (*semp).array_element_start = Some(populate_array_element_start);
    (*semp).array_element_end = Some(populate_array_element_end);
    (*semp).scalar = Some(populate_array_scalar);

    if pg_parse_json_or_errsave((*statep).lex, semp, (*ctx).escontext) {
        /* number of dimensions should be already known */
        Assert!((*ctx).ndims > 0 && !(*ctx).dims.is_null());
    }

    freeJsonLexContext((*statep).lex);

    !SOFT_ERROR_OCCURRED((*ctx).escontext)
}

/*
 * populate_array_dim_jsonb() -- Iterate recursively through jsonb sub-array
 *		elements and accumulate result using given ArrayBuildState.
 *
 * Returns false if we return partway through because of an error in a
 * subroutine.
 */
unsafe fn populate_array_dim_jsonb(
    ctx: *mut PopulateArrayContext, /* context */
    jbv: *mut JsonbValue,           /* jsonb sub-array */
    ndim: c_int,                    /* current dimension */
) -> bool {
    /* read whatever the type, as the C reads the union */
    let jbc: *mut JsonbContainer = (*jbv).val.binary.data;
    let mut it: *mut JsonbIterator;
    let mut tok: JsonbIteratorToken;
    let mut val = MaybeUninit::<JsonbValue>::uninit();
    let mut jsv = MaybeUninit::<JsValue>::uninit();

    check_stack_depth();

    /* Even scalars can end up here thanks to ExecEvalJsonCoercion(). */
    if (*jbv).type_ != jbvBinary || !JsonContainerIsArray(jbc) || JsonContainerIsScalar(jbc) {
        populate_array_report_expected_array(ctx, ndim - 1);
        /* Getting here means the error was reported softly. */
        Assert!(SOFT_ERROR_OCCURRED((*ctx).escontext));
        return false;
    }

    it = JsonbIteratorInit(jbc);

    tok = JsonbIteratorNext(&raw mut it, val.as_mut_ptr(), true);
    Assert!(tok == WJB_BEGIN_ARRAY);

    tok = JsonbIteratorNext(&raw mut it, val.as_mut_ptr(), true);

    /*
     * If the number of dimensions is not yet known and we have found end of
     * the array, or the first child element is not an array, then assign the
     * number of dimensions now.
     */
    if (*ctx).ndims <= 0
        && (tok == WJB_END_ARRAY
            || (tok == WJB_ELEM
                && ((*val.as_ptr()).type_ != jbvBinary
                    || !JsonContainerIsArray((*val.as_ptr()).val.binary.data))))
        && !populate_array_assign_ndims(ctx, ndim)
    {
        return false;
    }

    (*jsv.as_mut_ptr()).is_json = false;
    (*jsv.as_mut_ptr()).val.jsonb = val.as_mut_ptr();

    /* process all the array elements */
    while tok == WJB_ELEM {
        /*
         * Recurse only if the dimensions of dimensions is still unknown or if
         * it is not the innermost dimension.
         */
        if (*ctx).ndims > 0 && ndim >= (*ctx).ndims {
            if !populate_array_element(ctx, ndim, jsv.as_mut_ptr()) {
                return false;
            }
        } else {
            /* populate child sub-array */
            if !populate_array_dim_jsonb(ctx, val.as_mut_ptr(), ndim + 1) {
                return false;
            }

            /* number of dimensions should be already known */
            Assert!((*ctx).ndims > 0 && !(*ctx).dims.is_null());

            if !populate_array_check_dimension(ctx, ndim) {
                return false;
            }
        }

        tok = JsonbIteratorNext(&raw mut it, val.as_mut_ptr(), true);
    }

    Assert!(tok == WJB_END_ARRAY);

    /* free iterator, iterating until WJB_DONE */
    tok = JsonbIteratorNext(&raw mut it, val.as_mut_ptr(), true);
    Assert!(tok == WJB_DONE && it.is_null());
    let _ = tok;

    true
}

/*
 * Recursively populate an array from json/jsonb
 *
 * *isnull is set to true if an error is reported during parsing.
 */
unsafe fn populate_array(
    aio: *mut ArrayIOData,
    colname: *const c_char,
    mcxt: MemoryContext,
    jsv: *mut JsValue,
    isnull: *mut bool,
    escontext: *mut Node,
) -> Datum {
    let mut ctx = MaybeUninit::<PopulateArrayContext>::uninit();
    let ctxp: *mut PopulateArrayContext = ctx.as_mut_ptr();
    let result: Datum;
    let lbs: *mut c_int;
    let mut i: c_int;

    (*ctxp).aio = aio;
    (*ctxp).mcxt = mcxt;
    (*ctxp).acxt = CurrentMemoryContext;
    (*ctxp).astate = initArrayResult((*aio).element_type, (*ctxp).acxt, true);
    (*ctxp).colname = colname;
    (*ctxp).ndims = 0; /* unknown yet */
    (*ctxp).dims = null_mut();
    (*ctxp).sizes = null_mut();
    (*ctxp).escontext = escontext;

    if (*jsv).is_json {
        /* Return null if an error was found. */
        /*
         * int : size_t gives a size_t, converted to int by the call
         */
        if !populate_array_json(
            ctxp,
            (*jsv).val.json.str,
            (if (*jsv).val.json.len >= 0 {
                (*jsv).val.json.len as usize
            } else {
                strlen((*jsv).val.json.str)
            }) as c_int,
        ) {
            *isnull = true;
            return 0 as Datum;
        }
    } else {
        /* Return null if an error was found. */
        if !populate_array_dim_jsonb(ctxp, (*jsv).val.jsonb, 1) {
            *isnull = true;
            return 0 as Datum;
        }
        *(*ctxp).dims.offset(0) = *(*ctxp).sizes.offset(0);
    }

    Assert!((*ctxp).ndims > 0);

    lbs = palloc_array::<c_int>((*ctxp).ndims as Size);

    i = 0;
    while i < (*ctxp).ndims {
        *lbs.offset(i as isize) = 1;
        i += 1;
    }

    result = makeMdArrayResult(
        (*ctxp).astate,
        (*ctxp).ndims,
        (*ctxp).dims,
        lbs,
        (*ctxp).acxt,
        true,
    );

    pfree((*ctxp).dims as *mut c_void);
    pfree((*ctxp).sizes as *mut c_void);
    pfree(lbs as *mut c_void);

    *isnull = false;
    result
}

/*
 * Returns false if an error occurs, provided escontext points to an
 * ErrorSaveContext.
 */
unsafe fn JsValueToJsObject(jsv: *mut JsValue, jso: *mut JsObject, escontext: *mut Node) -> bool {
    pg_func!(JsValueToJsObject);
    (*jso).is_json = (*jsv).is_json;

    if (*jsv).is_json {
        /* convert plain-text json into a hash table */
        /* int : size_t gives a size_t, converted to int by the call */
        (*jso).val.json_hash = get_json_object_as_hash(
            (*jsv).val.json.str,
            (if (*jsv).val.json.len >= 0 {
                (*jsv).val.json.len as usize
            } else {
                strlen((*jsv).val.json.str)
            }) as c_int,
            c"populate_composite".as_ptr(),
            escontext,
        );
        Assert!(!(*jso).val.json_hash.is_null() || SOFT_ERROR_OCCURRED(escontext));
    } else {
        let jbv: *mut JsonbValue = (*jsv).val.jsonb;

        if (*jbv).type_ == jbvBinary && JsonContainerIsObject((*jbv).val.binary.data) {
            (*jso).val.jsonb_cont = (*jbv).val.binary.data;
        } else {
            let is_scalar: bool;

            is_scalar = IsAJsonbScalar(jbv)
                || ((*jbv).type_ == jbvBinary && JsonContainerIsScalar((*jbv).val.binary.data));
            errsave!(
                escontext,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                if is_scalar {
                    errmsg!("cannot call %s on a scalar", c"populate_composite".as_ptr())
                } else {
                    errmsg!("cannot call %s on an array", c"populate_composite".as_ptr())
                }
            );
        }
    }

    !SOFT_ERROR_OCCURRED(escontext)
}

/* acquire or update cached tuple descriptor for a composite type */
unsafe fn update_cached_tupdesc(io: *mut CompositeIOData, mcxt: MemoryContext) {
    if (*io).tupdesc.is_null()
        || (*(*io).tupdesc).tdtypeid != (*io).base_typid
        || (*(*io).tupdesc).tdtypmod != (*io).base_typmod
    {
        let tupdesc: TupleDesc = lookup_rowtype_tupdesc((*io).base_typid, (*io).base_typmod);
        let oldcxt: MemoryContext;

        if !(*io).tupdesc.is_null() {
            FreeTupleDesc((*io).tupdesc);
        }

        /* copy tuple desc without constraints into cache memory context */
        oldcxt = MemoryContextSwitchTo(mcxt);
        (*io).tupdesc = CreateTupleDescCopy(tupdesc);
        MemoryContextSwitchTo(oldcxt);

        ReleaseTupleDesc(tupdesc);
    }
}

/*
 * Recursively populate a composite (row type) value from json/jsonb
 *
 * Returns null if an error occurs in a subroutine, provided escontext points
 * to an ErrorSaveContext.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn populate_composite(
    io: *mut CompositeIOData,
    typid: Oid,
    colname: *const c_char,
    mcxt: MemoryContext,
    defaultval: HeapTupleHeader,
    jsv: *mut JsValue,
    isnull: *mut bool,
    escontext: *mut Node,
) -> Datum {
    let _ = colname;
    let result: Datum;

    /* acquire/update cached tuple descriptor */
    update_cached_tupdesc(io, mcxt);

    if *isnull {
        result = 0 as Datum;
    } else {
        let tuple: HeapTupleHeader;
        let mut jso = MaybeUninit::<JsObject>::uninit();

        /* prepare input value */
        if !JsValueToJsObject(jsv, jso.as_mut_ptr(), escontext) {
            *isnull = true;
            return 0 as Datum;
        }

        /* populate resulting record tuple */
        tuple = populate_record(
            (*io).tupdesc,
            &raw mut (*io).record_io,
            defaultval,
            mcxt,
            jso.as_mut_ptr(),
            escontext,
        );

        if SOFT_ERROR_OCCURRED(escontext) {
            *isnull = true;
            return 0 as Datum;
        }
        result = HeapTupleHeaderGetDatum(tuple);

        JsObjectFree(jso.as_mut_ptr());
    }

    /*
     * If it's domain over composite, check domain constraints.  (This should
     * probably get refactored so that we can see the TYPECAT value, but for
     * now, we can tell by comparing typid to base_typid.)
     */
    if typid != (*io).base_typid
        && typid != RECORDOID as Oid
        && !domain_check_safe(
            result,
            *isnull,
            typid,
            &raw mut (*io).domain_info,
            mcxt,
            escontext,
        )
    {
        *isnull = true;
        return 0 as Datum;
    }

    result
}

/*
 * Populate non-null scalar value from json/jsonb value.
 *
 * Returns null if an error occurs during the call to type input function,
 * provided escontext is valid.
 */
unsafe fn populate_scalar(
    io: *mut ScalarIOData,
    typid: Oid,
    typmod: int32,
    jsv: *mut JsValue,
    isnull: *mut bool,
    escontext: *mut Node,
    omit_quotes: bool,
) -> Datum {
    pg_func!(populate_scalar);
    /* set by InputFunctionCallSafe() */
    let mut res: Datum = 0;
    /* every path below assigns it, but the C initializes it */
    #[allow(unused_assignments)]
    let mut str: *mut c_char = null_mut();
    let mut json: *const c_char = null();

    if (*jsv).is_json {
        let len: c_int = (*jsv).val.json.len;

        json = (*jsv).val.json.str;
        Assert!(!json.is_null());

        /* If converting to json/jsonb, make string into valid JSON literal */
        if (typid == JSONOID as Oid || typid == JSONBOID as Oid)
            && (*jsv).val.json.type_ == JSON_TOKEN_STRING
        {
            let mut buf = MaybeUninit::<StringInfoData>::uninit();

            initStringInfo(buf.as_mut_ptr());
            if len >= 0 {
                escape_json_with_len(buf.as_mut_ptr(), json, len);
            } else {
                escape_json(buf.as_mut_ptr(), json);
            }
            str = (*buf.as_ptr()).data;
        } else if len >= 0 {
            /* create a NUL-terminated version */
            /* int + 1 is an int, converted to size_t by the call */
            str = palloc(len.wrapping_add(1) as Size) as *mut c_char;
            memcpy(str as *mut c_void, json as *const c_void, len as Size);
            *str.offset(len as isize) = b'\0' as c_char;
        } else {
            /* string is already NUL-terminated */
            str = json as *mut c_char;
        }
    } else {
        let jbv: *mut JsonbValue = (*jsv).val.jsonb;

        if (*jbv).type_ == jbvString && omit_quotes {
            str = pnstrdup((*jbv).val.string.val, (*jbv).val.string.len as Size);
        } else if typid == JSONBOID as Oid {
            let jsonb: *mut Jsonb = JsonbValueToJsonb(jbv); /* directly use jsonb */

            return JsonbPGetDatum(jsonb);
        }
        /* convert jsonb to string for typio call */
        else if typid == JSONOID as Oid && (*jbv).type_ != jbvBinary {
            /*
             * Convert scalar jsonb (non-scalars are passed here as jbvBinary)
             * to json string, preserving quotes around top-level strings.
             */
            let jsonb: *mut Jsonb = JsonbValueToJsonb(jbv);

            /* VARSIZE() is a Size, converted to int by the call */
            str = JsonbToCString(null_mut(), &raw mut (*jsonb).root, VARSIZE(jsonb) as c_int);
        } else if (*jbv).type_ == jbvString {
            /* quotes are stripped */
            str = pnstrdup((*jbv).val.string.val, (*jbv).val.string.len as Size);
        } else if (*jbv).type_ == jbvBool {
            str = pstrdup(if (*jbv).val.boolean {
                c"true".as_ptr()
            } else {
                c"false".as_ptr()
            });
        } else if (*jbv).type_ == jbvNumeric {
            str = DatumGetCString(DirectFunctionCall1(
                numeric_out,
                PointerGetDatum((*jbv).val.numeric),
            ));
        } else if (*jbv).type_ == jbvBinary {
            str = JsonbToCString(null_mut(), (*jbv).val.binary.data, (*jbv).val.binary.len);
        } else {
            elog!(ERROR, "unrecognized jsonb type: %d", (*jbv).type_ as c_int);
        }
    }

    if !InputFunctionCallSafe(
        &raw mut (*io).typiofunc,
        str,
        (*io).typioparam,
        typmod,
        escontext,
        &raw mut res,
    ) {
        res = 0 as Datum;
        *isnull = true;
    }

    /* free temporary buffer */
    if !core::ptr::eq(str as *const c_char, json) {
        pfree(str as *mut c_void);
    }

    res
}

#[allow(clippy::too_many_arguments)]
unsafe fn populate_domain(
    io: *mut DomainIOData,
    typid: Oid,
    colname: *const c_char,
    mcxt: MemoryContext,
    jsv: *mut JsValue,
    isnull: *mut bool,
    escontext: *mut Node,
    omit_quotes: bool,
) -> Datum {
    let res: Datum;

    if *isnull {
        res = 0 as Datum;
    } else {
        res = populate_record_field(
            (*io).base_io,
            (*io).base_typid,
            (*io).base_typmod,
            colname,
            mcxt,
            PointerGetDatum(null::<c_void>()),
            jsv,
            isnull,
            escontext,
            omit_quotes,
        );
        Assert!(!*isnull || SOFT_ERROR_OCCURRED(escontext));

        /*
         * If converting to the base type failed softly, the caller is going
         * to discard the result, so don't check the domain's constraints on
         * it; doing so might throw a hard error or overwrite the saved error.
         */
        if SOFT_ERROR_OCCURRED(escontext) {
            *isnull = true;
            return 0 as Datum;
        }
    }

    if !domain_check_safe(
        res,
        *isnull,
        typid,
        &raw mut (*io).domain_info,
        mcxt,
        escontext,
    ) {
        *isnull = true;
        return 0 as Datum;
    }

    res
}

/* prepare column metadata cache for the given type */
unsafe fn prepare_column_cache(
    column: *mut ColumnIOData,
    typid: Oid,
    typmod: int32,
    mcxt: MemoryContext,
    mut need_scalar: bool,
) {
    pg_func!(prepare_column_cache);
    let tup: HeapTuple;
    let type_: Form_pg_type;

    (*column).typid = typid;
    (*column).typmod = typmod;

    tup = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typid));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for type %u", typid);
    }

    type_ = GETSTRUCT(tup) as Form_pg_type;

    if (*type_).typtype == TYPTYPE_DOMAIN as c_char {
        /*
         * We can move directly to the bottom base type; domain_check() will
         * take care of checking all constraints for a stack of domains.
         */
        let base_typid: Oid;
        let mut base_typmod: int32 = typmod;

        base_typid = getBaseTypeAndTypmod(typid, &raw mut base_typmod);
        if get_typtype(base_typid) == TYPTYPE_COMPOSITE as c_char {
            /* domain over composite has its own code path */
            (*column).typcat = TYPECAT_COMPOSITE_DOMAIN;
            (*column).io.composite.record_io = null_mut();
            (*column).io.composite.tupdesc = null_mut();
            (*column).io.composite.base_typid = base_typid;
            (*column).io.composite.base_typmod = base_typmod;
            (*column).io.composite.domain_info = null_mut();
        } else {
            /* domain over anything else */
            (*column).typcat = TYPECAT_DOMAIN;
            (*column).io.domain.base_typid = base_typid;
            (*column).io.domain.base_typmod = base_typmod;
            (*column).io.domain.base_io =
                MemoryContextAllocZero(mcxt, size_of::<ColumnIOData>()) as *mut ColumnIOData;
            (*column).io.domain.domain_info = null_mut();
        }
    } else if (*type_).typtype == TYPTYPE_COMPOSITE as c_char || typid == RECORDOID as Oid {
        (*column).typcat = TYPECAT_COMPOSITE;
        (*column).io.composite.record_io = null_mut();
        (*column).io.composite.tupdesc = null_mut();
        (*column).io.composite.base_typid = typid;
        (*column).io.composite.base_typmod = typmod;
        (*column).io.composite.domain_info = null_mut();
    } else if IsTrueArrayType(type_) {
        (*column).typcat = TYPECAT_ARRAY;
        (*column).io.array.element_info =
            MemoryContextAllocZero(mcxt, size_of::<ColumnIOData>()) as *mut ColumnIOData;
        (*column).io.array.element_type = (*type_).typelem;
        /* array element typemod stored in attribute's typmod */
        (*column).io.array.element_typmod = typmod;
    } else {
        (*column).typcat = TYPECAT_SCALAR;
        need_scalar = true;
    }

    /* caller can force us to look up scalar_io info even for non-scalars */
    if need_scalar {
        /* set by getTypeInputInfo() */
        let mut typioproc: Oid = 0;

        getTypeInputInfo(
            typid,
            &raw mut typioproc,
            &raw mut (*column).scalar_io.typioparam,
        );
        fmgr_info_cxt(typioproc, &raw mut (*column).scalar_io.typiofunc, mcxt);
    }

    ReleaseSysCache(tup);
}

/*
 * Populate and return the value of specified type from a given json/jsonb
 * value 'json_val'.  'cache' is caller-specified pointer to save the
 * ColumnIOData that will be initialized on the 1st call and then reused
 * during any subsequent calls.  'mcxt' gives the memory context to allocate
 * the ColumnIOData and any other subsidiary memory in.  'escontext',
 * if not NULL, tells that any errors that occur should be handled softly.
 */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn json_populate_type(
    json_val: Datum,
    json_type: Oid,
    typid: Oid,
    typmod: int32,
    cache: *mut *mut c_void,
    mcxt: MemoryContext,
    isnull: *mut bool,
    omit_quotes: bool,
    escontext: *mut Node,
) -> Datum {
    let mut jsv: JsValue = zeroed();
    let mut jbv = MaybeUninit::<JsonbValue>::uninit();

    jsv.is_json = json_type == JSONOID as Oid;

    if *isnull {
        if jsv.is_json {
            jsv.val.json.str = null();
        } else {
            jsv.val.jsonb = null_mut();
        }
    } else if jsv.is_json {
        let json: *mut text = DatumGetTextPP(json_val);

        jsv.val.json.str = VARDATA_ANY(json);
        /* the size_t is converted to int by the assignment */
        jsv.val.json.len = VARSIZE_ANY_EXHDR(json) as c_int;
        jsv.val.json.type_ = JSON_TOKEN_INVALID; /* not used in populate_composite() */
    } else {
        let jsonb: *mut Jsonb = DatumGetJsonbP(json_val);

        jsv.val.jsonb = jbv.as_mut_ptr();

        if omit_quotes {
            let str: *mut c_char = JsonbUnquote(DatumGetJsonbP(json_val));

            /* fill the quote-stripped string */
            (*jbv.as_mut_ptr()).type_ = jbvString;
            /* the size_t is converted to int by the assignment */
            (*jbv.as_mut_ptr()).val.string.len = strlen(str) as c_int;
            (*jbv.as_mut_ptr()).val.string.val = str;
        } else {
            /* fill binary jsonb value pointing to jb */
            (*jbv.as_mut_ptr()).type_ = jbvBinary;
            (*jbv.as_mut_ptr()).val.binary.data = &raw mut (*jsonb).root;
            /* Size - int32: computed in Size, converted to int */
            (*jbv.as_mut_ptr()).val.binary.len =
                VARSIZE(jsonb).wrapping_sub(VARHDRSZ as Size) as c_int;
        }
    }

    if (*cache).is_null() {
        *cache = MemoryContextAllocZero(mcxt, size_of::<ColumnIOData>());
    }

    populate_record_field(
        *cache as *mut ColumnIOData,
        typid,
        typmod,
        null(),
        mcxt,
        PointerGetDatum(null::<c_void>()),
        &raw mut jsv,
        isnull,
        escontext,
        omit_quotes,
    )
}

/* recursively populate a record field or an array element from a json/jsonb value */
#[allow(clippy::too_many_arguments)]
unsafe fn populate_record_field(
    col: *mut ColumnIOData,
    typid: Oid,
    typmod: int32,
    colname: *const c_char,
    mcxt: MemoryContext,
    defaultval: Datum,
    jsv: *mut JsValue,
    isnull: *mut bool,
    escontext: *mut Node,
    omit_scalar_quotes: bool,
) -> Datum {
    pg_func!(populate_record_field);
    let mut typcat: TypeCat;

    check_stack_depth();

    /*
     * Prepare column metadata cache for the given type.  Force lookup of the
     * scalar_io data so that the json string hack below will work.
     */
    if (*col).typid != typid || (*col).typmod != typmod {
        prepare_column_cache(col, typid, typmod, mcxt, true);
    }

    *isnull = JsValueIsNull(jsv);

    typcat = (*col).typcat;

    /* try to convert json string to a non-scalar type through input function */
    if JsValueIsString(jsv)
        && (typcat == TYPECAT_ARRAY
            || typcat == TYPECAT_COMPOSITE
            || typcat == TYPECAT_COMPOSITE_DOMAIN)
    {
        typcat = TYPECAT_SCALAR;
    }

    /* we must perform domain checks for NULLs, otherwise exit immediately */
    if *isnull && typcat != TYPECAT_DOMAIN && typcat != TYPECAT_COMPOSITE_DOMAIN {
        return 0 as Datum;
    }

    match typcat {
        TYPECAT_SCALAR => populate_scalar(
            &raw mut (*col).scalar_io,
            typid,
            typmod,
            jsv,
            isnull,
            escontext,
            omit_scalar_quotes,
        ),

        TYPECAT_ARRAY => populate_array(
            &raw mut (*col).io.array,
            colname,
            mcxt,
            jsv,
            isnull,
            escontext,
        ),

        TYPECAT_COMPOSITE | TYPECAT_COMPOSITE_DOMAIN => populate_composite(
            &raw mut (*col).io.composite,
            typid,
            colname,
            mcxt,
            if !DatumGetPointer(defaultval).is_null() {
                DatumGetHeapTupleHeader(defaultval)
            } else {
                null_mut()
            },
            jsv,
            isnull,
            escontext,
        ),

        TYPECAT_DOMAIN => populate_domain(
            &raw mut (*col).io.domain,
            typid,
            colname,
            mcxt,
            jsv,
            isnull,
            escontext,
            omit_scalar_quotes,
        ),

        _ => {
            /* the C passes the enum (unsigned int) to %c; then return (Datum) 0 */
            elog!(ERROR, "unrecognized type category '%c'", typcat as c_int);
        }
    }
}

unsafe fn allocate_record_info(mcxt: MemoryContext, ncolumns: c_int) -> *mut RecordIOData {
    /* int * size_t: computed in size_t */
    let data: *mut RecordIOData = MemoryContextAlloc(
        mcxt,
        offset_of!(RecordIOData, columns)
            .wrapping_add((ncolumns as Size).wrapping_mul(size_of::<ColumnIOData>())),
    ) as *mut RecordIOData;

    (*data).record_type = InvalidOid;
    (*data).record_typmod = 0;
    (*data).ncolumns = ncolumns;
    MemSet(
        &raw mut (*data).columns as *mut ColumnIOData,
        0,
        size_of::<ColumnIOData>().wrapping_mul(ncolumns as Size),
    );

    data
}

unsafe fn JsObjectGetField(obj: *mut JsObject, field: *mut c_char, jsv: *mut JsValue) -> bool {
    (*jsv).is_json = (*obj).is_json;

    if (*jsv).is_json {
        let hashentry: *mut JsonHashEntry = hash_search(
            (*obj).val.json_hash,
            field as *const c_void,
            HASH_FIND,
            null_mut(),
        ) as *mut JsonHashEntry;

        (*jsv).val.json.type_ = if !hashentry.is_null() {
            (*hashentry).type_
        } else {
            JSON_TOKEN_NULL
        };
        (*jsv).val.json.str = if (*jsv).val.json.type_ == JSON_TOKEN_NULL {
            null()
        } else {
            (*hashentry).val
        };
        (*jsv).val.json.len = if !(*jsv).val.json.str.is_null() {
            -1
        } else {
            0
        }; /* null-terminated */

        !hashentry.is_null()
    } else {
        /* the size_t is converted to int by the call */
        (*jsv).val.jsonb = if (*obj).val.jsonb_cont.is_null() {
            null_mut()
        } else {
            getKeyJsonValueFromContainer(
                (*obj).val.jsonb_cont,
                field,
                strlen(field) as c_int,
                null_mut(),
            )
        };

        !(*jsv).val.jsonb.is_null()
    }
}

/* populate a record tuple from json/jsonb value */
unsafe fn populate_record(
    tupdesc: TupleDesc,
    record_p: *mut *mut RecordIOData,
    defaultval: HeapTupleHeader,
    mcxt: MemoryContext,
    obj: *mut JsObject,
    escontext: *mut Node,
) -> HeapTupleHeader {
    let mut record: *mut RecordIOData = *record_p;
    let values: *mut Datum;
    let nulls: *mut bool;
    let res: HeapTuple;
    let ncolumns: c_int = (*tupdesc).natts;
    let mut i: c_int;

    /*
     * if the input json is empty, we can only skip the rest if we were passed
     * in a non-null record, since otherwise there may be issues with domain
     * nulls.
     */
    if !defaultval.is_null() && JsObjectIsEmpty(obj) {
        /*
         * XXX: There's currently no guarantee that the default tuple matches
         * the tupledesc without this check. But this should probably have
         * been enforced much earlier.
         */
        if HeapTupleHeaderIsVersionedDatum(defaultval) {
            heap_datum_check(defaultval, tupdesc);
        }

        return defaultval;
    }

    /* (re)allocate metadata cache */
    if record.is_null() || (*record).ncolumns != ncolumns {
        record = allocate_record_info(mcxt, ncolumns);
        *record_p = record;
    }

    /* invalidate metadata cache if the record type has changed */
    if (*record).record_type != (*tupdesc).tdtypeid
        || (*record).record_typmod != (*tupdesc).tdtypmod
    {
        /* int * size_t: computed in size_t */
        MemSet(
            record,
            0,
            offset_of!(RecordIOData, columns)
                .wrapping_add((ncolumns as Size).wrapping_mul(size_of::<ColumnIOData>())),
        );
        (*record).record_type = (*tupdesc).tdtypeid;
        (*record).record_typmod = (*tupdesc).tdtypmod;
        (*record).ncolumns = ncolumns;
    }

    /* int * size_t: computed in size_t */
    values = palloc((ncolumns as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
    nulls = palloc((ncolumns as Size).wrapping_mul(size_of::<bool>())) as *mut bool;

    if !defaultval.is_null() {
        let mut tuple = MaybeUninit::<HeapTupleData>::uninit();
        let tuplep: *mut HeapTupleData = tuple.as_mut_ptr();

        /* Build a temporary HeapTuple control structure */
        (*tuplep).t_len = HeapTupleHeaderGetDatumLength(defaultval);
        ItemPointerSetInvalid(&raw mut (*tuplep).t_self);
        (*tuplep).t_tableOid = InvalidOid;
        (*tuplep).t_data = defaultval;

        /* Break down the tuple into fields */
        heap_deform_tuple(tuplep, tupdesc, values, nulls);
    } else {
        i = 0;
        while i < ncolumns {
            *values.offset(i as isize) = 0 as Datum;
            *nulls.offset(i as isize) = true;
            i += 1;
        }
    }

    i = 0;
    while i < ncolumns {
        let att: Form_pg_attribute = TupleDescAttr(tupdesc, i);
        let colname: *mut c_char = NameStr(&raw const (*att).attname);
        let mut field: JsValue = zeroed();
        let found: bool;

        /* Ignore dropped columns in datatype */
        if (*att).attisdropped {
            *nulls.offset(i as isize) = true;
            i += 1;
            continue;
        }

        found = JsObjectGetField(obj, colname, &raw mut field);

        /*
         * we can't just skip here if the key wasn't found since we might have
         * a domain to deal with. If we were passed in a non-null record
         * datum, we assume that the existing values are valid (if they're
         * not, then it's not our fault), but if we were passed in a null,
         * then every field which we don't populate needs to be run through
         * the input function just in case it's a domain type.
         */
        if !defaultval.is_null() && !found {
            i += 1;
            continue;
        }

        *values.offset(i as isize) = populate_record_field(
            (&raw mut (*record).columns as *mut ColumnIOData).offset(i as isize),
            (*att).atttypid,
            (*att).atttypmod,
            colname,
            mcxt,
            if *nulls.offset(i as isize) {
                0 as Datum
            } else {
                *values.offset(i as isize)
            },
            &raw mut field,
            nulls.offset(i as isize),
            escontext,
            false,
        );

        /*
         * Once a column has failed softly, the caller is going to discard the
         * whole tuple, so don't populate the remaining columns; doing so
         * might throw a hard error or overwrite the saved error.
         */
        if SOFT_ERROR_OCCURRED(escontext) {
            break;
        }
        i += 1;
    }

    res = heap_form_tuple(tupdesc, values, nulls);

    pfree(values as *mut c_void);
    pfree(nulls as *mut c_void);

    (*res).t_data
}

/*
 * Setup for json{b}_populate_record{set}: result type will be same as first
 * argument's type --- unless first argument is "null::record", which we can't
 * extract type info from; we handle that later.
 */
unsafe fn get_record_type_from_argument(
    fcinfo: FunctionCallInfo,
    funcname: *const c_char,
    cache: *mut PopulateRecordCache,
) {
    pg_func!(get_record_type_from_argument);
    (*cache).argtype = get_fn_expr_argtype((*fcinfo).flinfo, 0);
    prepare_column_cache(
        &raw mut (*cache).c,
        (*cache).argtype,
        -1,
        (*cache).fn_mcxt,
        false,
    );
    if (*cache).c.typcat != TYPECAT_COMPOSITE && (*cache).c.typcat != TYPECAT_COMPOSITE_DOMAIN {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            /* translator: %s is a function name, eg json_to_record */
            errmsg!("first argument of %s must be a row type", funcname)
        );
    }
}

/*
 * Setup for json{b}_to_record{set}: result type is specified by calling
 * query.  We'll also use this code for json{b}_populate_record{set},
 * if we discover that the first argument is a null of type RECORD.
 *
 * Here it is syntactically impossible to specify the target type
 * as domain-over-composite.
 */
unsafe fn get_record_type_from_query(
    fcinfo: FunctionCallInfo,
    funcname: *const c_char,
    cache: *mut PopulateRecordCache,
) {
    pg_func!(get_record_type_from_query);
    /* set by get_call_result_type() */
    let mut tupdesc: TupleDesc = null_mut();
    let old_cxt: MemoryContext;

    if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            /* translator: %s is a function name, eg json_to_record */
            errmsg!("could not determine row type for result of %s", funcname),
            errhint!(
                "Provide a non-null record argument, or call the function in the FROM clause using a column definition list."
            )
        );
    }

    Assert!(!tupdesc.is_null());
    (*cache).argtype = (*tupdesc).tdtypeid;

    /* If we go through this more than once, avoid memory leak */
    if !(*cache).c.io.composite.tupdesc.is_null() {
        FreeTupleDesc((*cache).c.io.composite.tupdesc);
    }

    /* Save identified tupdesc */
    old_cxt = MemoryContextSwitchTo((*cache).fn_mcxt);
    (*cache).c.io.composite.tupdesc = CreateTupleDescCopy(tupdesc);
    (*cache).c.io.composite.base_typid = (*tupdesc).tdtypeid;
    (*cache).c.io.composite.base_typmod = (*tupdesc).tdtypmod;
    MemoryContextSwitchTo(old_cxt);
}

/*
 * common worker for json{b}_populate_record() and json{b}_to_record()
 * is_json and have_record_arg identify the specific function
 */
unsafe fn populate_record_worker(
    fcinfo: FunctionCallInfo,
    funcname: *const c_char,
    is_json: bool,
    have_record_arg: bool,
    escontext: *mut Node,
) -> Datum {
    let json_arg_num: c_int = if have_record_arg { 1 } else { 0 };
    let mut jsv: JsValue = zeroed();
    let rec: HeapTupleHeader;
    let rettuple: Datum;
    let mut isnull: bool;
    let mut jbv = MaybeUninit::<JsonbValue>::uninit();
    let fnmcxt: MemoryContext = (*(*fcinfo).flinfo).fn_mcxt;
    let mut cache: *mut PopulateRecordCache =
        (*(*fcinfo).flinfo).fn_extra as *mut PopulateRecordCache;

    /*
     * If first time through, identify input/result record type.  Note that
     * this stanza looks only at fcinfo context, which can't change during the
     * query; so we may not be able to fully resolve a RECORD input type yet.
     */
    if cache.is_null() {
        cache = MemoryContextAllocZero(fnmcxt, size_of::<PopulateRecordCache>())
            as *mut PopulateRecordCache;
        (*(*fcinfo).flinfo).fn_extra = cache as *mut c_void;
        (*cache).fn_mcxt = fnmcxt;

        if have_record_arg {
            get_record_type_from_argument(fcinfo, funcname, cache);
        } else {
            get_record_type_from_query(fcinfo, funcname, cache);
        }
    }

    /* Collect record arg if we have one */
    if !have_record_arg {
        rec = null_mut(); /* it's json{b}_to_record() */
    } else if !PG_ARGISNULL(fcinfo, 0) {
        rec = PG_GETARG_HEAPTUPLEHEADER(fcinfo, 0);

        /*
         * When declared arg type is RECORD, identify actual record type from
         * the tuple itself.
         */
        if (*cache).argtype == RECORDOID as Oid {
            (*cache).c.io.composite.base_typid = HeapTupleHeaderGetTypeId(rec);
            (*cache).c.io.composite.base_typmod = HeapTupleHeaderGetTypMod(rec);
        }
    } else {
        rec = null_mut();

        /*
         * When declared arg type is RECORD, identify actual record type from
         * calling query, or fail if we can't.
         */
        if (*cache).argtype == RECORDOID as Oid {
            get_record_type_from_query(fcinfo, funcname, cache);
            /* This can't change argtype, which is important for next time */
            Assert!((*cache).argtype == RECORDOID as Oid);
        }
    }

    /* If no JSON argument, just return the record (if any) unchanged */
    if PG_ARGISNULL(fcinfo, json_arg_num as usize) {
        if !rec.is_null() {
            return PointerGetDatum(rec);
        } else {
            PG_RETURN_NULL!(fcinfo);
        }
    }

    jsv.is_json = is_json;

    if is_json {
        let json: *mut text = PG_GETARG_TEXT_PP(fcinfo, json_arg_num as usize);

        jsv.val.json.str = VARDATA_ANY(json);
        /* the size_t is converted to int by the assignment */
        jsv.val.json.len = VARSIZE_ANY_EXHDR(json) as c_int;
        jsv.val.json.type_ = JSON_TOKEN_INVALID; /* not used in populate_composite() */
    } else {
        let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, json_arg_num as usize);

        jsv.val.jsonb = jbv.as_mut_ptr();

        /* fill binary jsonb value pointing to jb */
        (*jbv.as_mut_ptr()).type_ = jbvBinary;
        (*jbv.as_mut_ptr()).val.binary.data = &raw mut (*jb).root;
        /* Size - int32: computed in Size, converted to int */
        (*jbv.as_mut_ptr()).val.binary.len = VARSIZE(jb).wrapping_sub(VARHDRSZ as Size) as c_int;
    }

    isnull = false;
    rettuple = populate_composite(
        &raw mut (*cache).c.io.composite,
        (*cache).argtype,
        null(),
        fnmcxt,
        rec,
        &raw mut jsv,
        &raw mut isnull,
        escontext,
    );
    Assert!(!isnull || SOFT_ERROR_OCCURRED(escontext));

    rettuple
}

/*
 * get_json_object_as_hash
 *
 * Decomposes a json object into a hash table.
 *
 * Returns the hash table if the json is parsed successfully, NULL otherwise.
 */
unsafe fn get_json_object_as_hash(
    json: *const c_char,
    len: c_int,
    funcname: *const c_char,
    escontext: *mut Node,
) -> *mut HTAB {
    let mut ctl = MaybeUninit::<HASHCTL>::uninit();
    let mut tab: *mut HTAB;
    let state: *mut JHashState;
    let sem: *mut JsonSemAction;

    (*ctl.as_mut_ptr()).keysize = NAMEDATALEN as Size;
    (*ctl.as_mut_ptr()).entrysize = size_of::<JsonHashEntry>();
    (*ctl.as_mut_ptr()).hcxt = CurrentMemoryContext;
    tab = hash_create(
        c"json object hashtable".as_ptr(),
        100,
        ctl.as_ptr(),
        HASH_ELEM | HASH_STRINGS | HASH_CONTEXT,
    );

    state = palloc0_object::<JHashState>();
    sem = palloc0_object::<JsonSemAction>();

    (*state).function_name = funcname;
    (*state).hash = tab;
    /* the int is converted to size_t by the call */
    (*state).lex =
        makeJsonLexContextCstringLen(null_mut(), json, len as usize, GetDatabaseEncoding(), true);

    (*sem).semstate = state as *mut c_void;
    (*sem).array_start = Some(hash_array_start);
    (*sem).scalar = Some(hash_scalar);
    (*sem).object_field_start = Some(hash_object_field_start);
    (*sem).object_field_end = Some(hash_object_field_end);

    if !pg_parse_json_or_errsave((*state).lex, sem, escontext) {
        hash_destroy((*state).hash);
        tab = null_mut();
    }

    freeJsonLexContext((*state).lex);

    tab
}

unsafe extern "C" fn hash_object_field_start(
    state: *mut c_void,
    fname: *mut c_char,
    isnull: bool,
) -> JsonParseErrorType {
    let _ = (fname, isnull);
    let _state: *mut JHashState = state as *mut JHashState;

    if (*(*_state).lex).lex_level > 1 {
        return JSON_SUCCESS;
    }

    /* remember token type */
    (*_state).saved_token_type = (*(*_state).lex).token_type;

    if (*(*_state).lex).token_type == JSON_TOKEN_ARRAY_START
        || (*(*_state).lex).token_type == JSON_TOKEN_OBJECT_START
    {
        /* remember start position of the whole text of the subobject */
        (*_state).save_json_start = (*(*_state).lex).token_start;
    } else {
        /* must be a scalar */
        (*_state).save_json_start = null();
    }

    JSON_SUCCESS
}

unsafe extern "C" fn hash_object_field_end(
    state: *mut c_void,
    fname: *mut c_char,
    isnull: bool,
) -> JsonParseErrorType {
    let _ = isnull;
    let _state: *mut JHashState = state as *mut JHashState;
    let hashentry: *mut JsonHashEntry;
    /* set by hash_search() */
    let mut found: bool = false;

    /*
     * Ignore nested fields.
     */
    if (*(*_state).lex).lex_level > 1 {
        return JSON_SUCCESS;
    }

    /*
     * Ignore field names >= NAMEDATALEN - they can't match a record field.
     * (Note: without this test, the hash code would truncate the string at
     * NAMEDATALEN-1, and could then match against a similarly-truncated
     * record field name.  That would be a reasonable behavior, but this code
     * has previously insisted on exact equality, so we keep this behavior.)
     */
    /* size_t >= int: the int is converted to size_t */
    if strlen(fname) >= NAMEDATALEN as usize {
        return JSON_SUCCESS;
    }

    hashentry = hash_search(
        (*_state).hash,
        fname as *const c_void,
        HASH_ENTER,
        &raw mut found,
    ) as *mut JsonHashEntry;

    /*
     * found being true indicates a duplicate. We don't do anything about
     * that, a later field with the same name overrides the earlier field.
     */

    (*hashentry).type_ = (*_state).saved_token_type;
    Assert!(isnull == ((*hashentry).type_ == JSON_TOKEN_NULL));

    if !(*_state).save_json_start.is_null() {
        /* the ptrdiff_t is converted to int by the initialization */
        let len: c_int = (*(*_state).lex)
            .prev_token_terminator
            .offset_from((*_state).save_json_start) as c_int;
        /* (int + 1) * size_t: computed in size_t */
        let val: *mut c_char =
            palloc((len.wrapping_add(1) as Size).wrapping_mul(size_of::<c_char>())) as *mut c_char;

        memcpy(
            val as *mut c_void,
            (*_state).save_json_start as *const c_void,
            len as Size,
        );
        *val.offset(len as isize) = b'\0' as c_char;
        (*hashentry).val = val;
    } else {
        /* must have had a scalar instead */
        (*hashentry).val = (*_state).saved_scalar;
    }

    JSON_SUCCESS
}

unsafe extern "C" fn hash_array_start(state: *mut c_void) -> JsonParseErrorType {
    pg_func!(hash_array_start);
    let _state: *mut JHashState = state as *mut JHashState;

    if (*(*_state).lex).lex_level == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot call %s on an array", (*_state).function_name)
        );
    }

    JSON_SUCCESS
}

unsafe extern "C" fn hash_scalar(
    state: *mut c_void,
    token: *mut c_char,
    tokentype: JsonTokenType,
) -> JsonParseErrorType {
    pg_func!(hash_scalar);
    let _ = tokentype;
    let _state: *mut JHashState = state as *mut JHashState;

    if (*(*_state).lex).lex_level == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot call %s on a scalar", (*_state).function_name)
        );
    }

    if (*(*_state).lex).lex_level == 1 {
        (*_state).saved_scalar = token;
        /* saved_token_type must already be set in hash_object_field_start() */
        Assert!((*_state).saved_token_type == tokentype);
    }

    JSON_SUCCESS
}

/*
 * SQL function json_populate_recordset
 *
 * set fields in a set of records from the argument json,
 * which must be an array of objects.
 *
 * similar to json_populate_record, but the tuple-building code
 * is pushed down into the semantic action handlers so it's done
 * per object in the array.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_populate_recordset(fcinfo: FunctionCallInfo) -> Datum {
    populate_recordset_worker(fcinfo, c"jsonb_populate_recordset".as_ptr(), false, true)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_to_recordset(fcinfo: FunctionCallInfo) -> Datum {
    populate_recordset_worker(fcinfo, c"jsonb_to_recordset".as_ptr(), false, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_populate_recordset(fcinfo: FunctionCallInfo) -> Datum {
    populate_recordset_worker(fcinfo, c"json_populate_recordset".as_ptr(), true, true)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_to_recordset(fcinfo: FunctionCallInfo) -> Datum {
    populate_recordset_worker(fcinfo, c"json_to_recordset".as_ptr(), true, false)
}

unsafe fn populate_recordset_record(state: *mut PopulateRecordsetState, obj: *mut JsObject) {
    let cache: *mut PopulateRecordCache = (*state).cache;
    let tuphead: HeapTupleHeader;
    let mut tuple = MaybeUninit::<HeapTupleData>::uninit();
    let tuplep: *mut HeapTupleData = tuple.as_mut_ptr();

    /* acquire/update cached tuple descriptor */
    update_cached_tupdesc(&raw mut (*cache).c.io.composite, (*cache).fn_mcxt);

    /* replace record fields from json */
    tuphead = populate_record(
        (*cache).c.io.composite.tupdesc,
        &raw mut (*cache).c.io.composite.record_io,
        (*state).rec,
        (*cache).fn_mcxt,
        obj,
        null_mut(),
    );

    /* if it's domain over composite, check domain constraints */
    if (*cache).c.typcat == TYPECAT_COMPOSITE_DOMAIN {
        let _ = domain_check_safe(
            HeapTupleHeaderGetDatum(tuphead),
            false,
            (*cache).argtype,
            &raw mut (*cache).c.io.composite.domain_info,
            (*cache).fn_mcxt,
            null_mut(),
        );
    }

    /* ok, save into tuplestore */
    (*tuplep).t_len = HeapTupleHeaderGetDatumLength(tuphead);
    ItemPointerSetInvalid(&raw mut (*tuplep).t_self);
    (*tuplep).t_tableOid = InvalidOid;
    (*tuplep).t_data = tuphead;

    tuplestore_puttuple((*state).tuple_store, tuplep);
}

/*
 * common worker for json{b}_populate_recordset() and json{b}_to_recordset()
 * is_json and have_record_arg identify the specific function
 */
unsafe fn populate_recordset_worker(
    fcinfo: FunctionCallInfo,
    funcname: *const c_char,
    is_json: bool,
    have_record_arg: bool,
) -> Datum {
    pg_func!(populate_recordset_worker);
    let json_arg_num: c_int = if have_record_arg { 1 } else { 0 };
    let rsi: *mut ReturnSetInfo;
    let old_cxt: MemoryContext;
    let rec: HeapTupleHeader;
    let mut cache: *mut PopulateRecordCache =
        (*(*fcinfo).flinfo).fn_extra as *mut PopulateRecordCache;
    let state: *mut PopulateRecordsetState;

    rsi = (*fcinfo).resultinfo as *mut ReturnSetInfo;

    if rsi.is_null() || !IsA(rsi, T_ReturnSetInfo) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("set-valued function called in context that cannot accept a set")
        );
    }

    /* the enum constant is an int in C */
    if ((*rsi).allowedModes & SFRM_Materialize as c_int) == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("materialize mode required, but it is not allowed in this context")
        );
    }

    (*rsi).returnMode = SFRM_Materialize;

    /*
     * If first time through, identify input/result record type.  Note that
     * this stanza looks only at fcinfo context, which can't change during the
     * query; so we may not be able to fully resolve a RECORD input type yet.
     */
    if cache.is_null() {
        cache = MemoryContextAllocZero(
            (*(*fcinfo).flinfo).fn_mcxt,
            size_of::<PopulateRecordCache>(),
        ) as *mut PopulateRecordCache;
        (*(*fcinfo).flinfo).fn_extra = cache as *mut c_void;
        (*cache).fn_mcxt = (*(*fcinfo).flinfo).fn_mcxt;

        if have_record_arg {
            get_record_type_from_argument(fcinfo, funcname, cache);
        } else {
            get_record_type_from_query(fcinfo, funcname, cache);
        }
    }

    /* Collect record arg if we have one */
    if !have_record_arg {
        rec = null_mut(); /* it's json{b}_to_recordset() */
    } else if !PG_ARGISNULL(fcinfo, 0) {
        rec = PG_GETARG_HEAPTUPLEHEADER(fcinfo, 0);

        /*
         * When declared arg type is RECORD, identify actual record type from
         * the tuple itself.
         */
        if (*cache).argtype == RECORDOID as Oid {
            (*cache).c.io.composite.base_typid = HeapTupleHeaderGetTypeId(rec);
            (*cache).c.io.composite.base_typmod = HeapTupleHeaderGetTypMod(rec);
        }
    } else {
        rec = null_mut();

        /*
         * When declared arg type is RECORD, identify actual record type from
         * calling query, or fail if we can't.
         */
        if (*cache).argtype == RECORDOID as Oid {
            get_record_type_from_query(fcinfo, funcname, cache);
            /* This can't change argtype, which is important for next time */
            Assert!((*cache).argtype == RECORDOID as Oid);
        }
    }

    /* if the json is null send back an empty set */
    if PG_ARGISNULL(fcinfo, json_arg_num as usize) {
        PG_RETURN_NULL!(fcinfo);
    }

    /*
     * Forcibly update the cached tupdesc, to ensure we have the right tupdesc
     * to return even if the JSON contains no rows.
     */
    update_cached_tupdesc(&raw mut (*cache).c.io.composite, (*cache).fn_mcxt);

    state = palloc0_object::<PopulateRecordsetState>();

    /* make tuplestore in a sufficiently long-lived memory context */
    old_cxt = MemoryContextSwitchTo((*(*rsi).econtext).ecxt_per_query_memory);
    /* the int is converted to bool by the call */
    (*state).tuple_store = tuplestore_begin_heap(
        ((*rsi).allowedModes & SFRM_Materialize_Random as c_int) != 0,
        false,
        work_mem,
    );
    MemoryContextSwitchTo(old_cxt);

    (*state).function_name = funcname;
    (*state).cache = cache;
    (*state).rec = rec;

    if is_json {
        let json: *mut text = PG_GETARG_TEXT_PP(fcinfo, json_arg_num as usize);
        let mut lex = MaybeUninit::<JsonLexContext>::uninit();
        let sem: *mut JsonSemAction;

        sem = palloc0_object::<JsonSemAction>();

        makeJsonLexContext(lex.as_mut_ptr(), json, true);

        (*sem).semstate = state as *mut c_void;
        (*sem).array_start = Some(populate_recordset_array_start);
        (*sem).array_element_start = Some(populate_recordset_array_element_start);
        (*sem).scalar = Some(populate_recordset_scalar);
        (*sem).object_field_start = Some(populate_recordset_object_field_start);
        (*sem).object_field_end = Some(populate_recordset_object_field_end);
        (*sem).object_start = Some(populate_recordset_object_start);
        (*sem).object_end = Some(populate_recordset_object_end);

        (*state).lex = lex.as_mut_ptr();

        pg_parse_json_or_ereport(lex.as_mut_ptr(), sem);

        freeJsonLexContext(lex.as_mut_ptr());
        (*state).lex = null_mut();
    } else {
        let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, json_arg_num as usize);
        let mut it: *mut JsonbIterator;
        let mut v = MaybeUninit::<JsonbValue>::uninit();
        let mut skipNested: bool = false;
        let mut r: JsonbIteratorToken;

        if JB_ROOT_IS_SCALAR(jb) || !JB_ROOT_IS_ARRAY(jb) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("cannot call %s on a non-array", funcname)
            );
        }

        it = JsonbIteratorInit(&raw mut (*jb).root);

        loop {
            r = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), skipNested);
            if r == WJB_DONE {
                break;
            }

            skipNested = true;

            if r == WJB_ELEM {
                let mut obj = MaybeUninit::<JsObject>::uninit();

                if (*v.as_ptr()).type_ != jbvBinary
                    || !JsonContainerIsObject((*v.as_ptr()).val.binary.data)
                {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                        errmsg!("argument of %s must be an array of objects", funcname)
                    );
                }

                (*obj.as_mut_ptr()).is_json = false;
                (*obj.as_mut_ptr()).val.jsonb_cont = (*v.as_ptr()).val.binary.data;

                populate_recordset_record(state, obj.as_mut_ptr());
            }
        }
    }

    /*
     * Note: we must copy the cached tupdesc because the executor will free
     * the passed-back setDesc, but we want to hang onto the cache in case
     * we're called again in the same query.
     */
    (*rsi).setResult = (*state).tuple_store;
    (*rsi).setDesc = CreateTupleDescCopy((*cache).c.io.composite.tupdesc);

    PG_RETURN_NULL!(fcinfo);
}

unsafe extern "C" fn populate_recordset_object_start(state: *mut c_void) -> JsonParseErrorType {
    pg_func!(populate_recordset_object_start);
    let _state: *mut PopulateRecordsetState = state as *mut PopulateRecordsetState;
    let lex_level: c_int = (*(*_state).lex).lex_level;
    let mut ctl = MaybeUninit::<HASHCTL>::uninit();

    /* Reject object at top level: we must have an array at level 0 */
    if lex_level == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot call %s on an object", (*_state).function_name)
        );
    }

    /* Nested objects require no special processing */
    if lex_level > 1 {
        return JSON_SUCCESS;
    }

    /* Object at level 1: set up a new hash table for this object */
    (*ctl.as_mut_ptr()).keysize = NAMEDATALEN as Size;
    (*ctl.as_mut_ptr()).entrysize = size_of::<JsonHashEntry>();
    (*ctl.as_mut_ptr()).hcxt = CurrentMemoryContext;
    (*_state).json_hash = hash_create(
        c"json object hashtable".as_ptr(),
        100,
        ctl.as_ptr(),
        HASH_ELEM | HASH_STRINGS | HASH_CONTEXT,
    );

    JSON_SUCCESS
}

unsafe extern "C" fn populate_recordset_object_end(state: *mut c_void) -> JsonParseErrorType {
    let _state: *mut PopulateRecordsetState = state as *mut PopulateRecordsetState;
    let mut obj = MaybeUninit::<JsObject>::uninit();

    /* Nested objects require no special processing */
    if (*(*_state).lex).lex_level > 1 {
        return JSON_SUCCESS;
    }

    (*obj.as_mut_ptr()).is_json = true;
    (*obj.as_mut_ptr()).val.json_hash = (*_state).json_hash;

    /* Otherwise, construct and return a tuple based on this level-1 object */
    populate_recordset_record(_state, obj.as_mut_ptr());

    /* Done with hash for this object */
    hash_destroy((*_state).json_hash);
    (*_state).json_hash = null_mut();

    JSON_SUCCESS
}

unsafe extern "C" fn populate_recordset_array_element_start(
    state: *mut c_void,
    isnull: bool,
) -> JsonParseErrorType {
    pg_func!(populate_recordset_array_element_start);
    let _ = isnull;
    let _state: *mut PopulateRecordsetState = state as *mut PopulateRecordsetState;

    if (*(*_state).lex).lex_level == 1 && (*(*_state).lex).token_type != JSON_TOKEN_OBJECT_START {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "argument of %s must be an array of objects",
                (*_state).function_name
            )
        );
    }

    JSON_SUCCESS
}

unsafe extern "C" fn populate_recordset_array_start(state: *mut c_void) -> JsonParseErrorType {
    let _ = state;
    /* nothing to do */
    JSON_SUCCESS
}

unsafe extern "C" fn populate_recordset_scalar(
    state: *mut c_void,
    token: *mut c_char,
    tokentype: JsonTokenType,
) -> JsonParseErrorType {
    pg_func!(populate_recordset_scalar);
    let _ = tokentype;
    let _state: *mut PopulateRecordsetState = state as *mut PopulateRecordsetState;

    if (*(*_state).lex).lex_level == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot call %s on a scalar", (*_state).function_name)
        );
    }

    if (*(*_state).lex).lex_level == 2 {
        (*_state).saved_scalar = token;
    }

    JSON_SUCCESS
}

unsafe extern "C" fn populate_recordset_object_field_start(
    state: *mut c_void,
    fname: *mut c_char,
    isnull: bool,
) -> JsonParseErrorType {
    let _ = (fname, isnull);
    let _state: *mut PopulateRecordsetState = state as *mut PopulateRecordsetState;

    if (*(*_state).lex).lex_level > 2 {
        return JSON_SUCCESS;
    }

    (*_state).saved_token_type = (*(*_state).lex).token_type;

    if (*(*_state).lex).token_type == JSON_TOKEN_ARRAY_START
        || (*(*_state).lex).token_type == JSON_TOKEN_OBJECT_START
    {
        (*_state).save_json_start = (*(*_state).lex).token_start;
    } else {
        (*_state).save_json_start = null();
    }

    JSON_SUCCESS
}

unsafe extern "C" fn populate_recordset_object_field_end(
    state: *mut c_void,
    fname: *mut c_char,
    isnull: bool,
) -> JsonParseErrorType {
    let _ = isnull;
    let _state: *mut PopulateRecordsetState = state as *mut PopulateRecordsetState;
    let hashentry: *mut JsonHashEntry;
    /* set by hash_search() */
    let mut found: bool = false;

    /*
     * Ignore nested fields.
     */
    if (*(*_state).lex).lex_level > 2 {
        return JSON_SUCCESS;
    }

    /*
     * Ignore field names >= NAMEDATALEN - they can't match a record field.
     * (Note: without this test, the hash code would truncate the string at
     * NAMEDATALEN-1, and could then match against a similarly-truncated
     * record field name.  That would be a reasonable behavior, but this code
     * has previously insisted on exact equality, so we keep this behavior.)
     */
    /* size_t >= int: the int is converted to size_t */
    if strlen(fname) >= NAMEDATALEN as usize {
        return JSON_SUCCESS;
    }

    hashentry = hash_search(
        (*_state).json_hash,
        fname as *const c_void,
        HASH_ENTER,
        &raw mut found,
    ) as *mut JsonHashEntry;

    /*
     * found being true indicates a duplicate. We don't do anything about
     * that, a later field with the same name overrides the earlier field.
     */

    (*hashentry).type_ = (*_state).saved_token_type;
    Assert!(isnull == ((*hashentry).type_ == JSON_TOKEN_NULL));

    if !(*_state).save_json_start.is_null() {
        /* the ptrdiff_t is converted to int by the initialization */
        let len: c_int = (*(*_state).lex)
            .prev_token_terminator
            .offset_from((*_state).save_json_start) as c_int;
        /* (int + 1) * size_t: computed in size_t */
        let val: *mut c_char =
            palloc((len.wrapping_add(1) as Size).wrapping_mul(size_of::<c_char>())) as *mut c_char;

        memcpy(
            val as *mut c_void,
            (*_state).save_json_start as *const c_void,
            len as Size,
        );
        *val.offset(len as isize) = b'\0' as c_char;
        (*hashentry).val = val;
    } else {
        /* must have had a scalar instead */
        (*hashentry).val = (*_state).saved_scalar;
    }

    JSON_SUCCESS
}

/*
 * Semantic actions for json_strip_nulls.
 *
 * Simply repeat the input on the output unless we encounter
 * a null object field. State for this is set when the field
 * is started and reset when the scalar action (which must be next)
 * is called.
 */

unsafe extern "C" fn sn_object_start(state: *mut c_void) -> JsonParseErrorType {
    let _state: *mut StripnullState = state as *mut StripnullState;

    appendStringInfoCharMacro((*_state).strval, b'{' as c_char);

    JSON_SUCCESS
}

unsafe extern "C" fn sn_object_end(state: *mut c_void) -> JsonParseErrorType {
    let _state: *mut StripnullState = state as *mut StripnullState;

    appendStringInfoCharMacro((*_state).strval, b'}' as c_char);

    JSON_SUCCESS
}

unsafe extern "C" fn sn_array_start(state: *mut c_void) -> JsonParseErrorType {
    let _state: *mut StripnullState = state as *mut StripnullState;

    appendStringInfoCharMacro((*_state).strval, b'[' as c_char);

    JSON_SUCCESS
}

unsafe extern "C" fn sn_array_end(state: *mut c_void) -> JsonParseErrorType {
    let _state: *mut StripnullState = state as *mut StripnullState;

    appendStringInfoCharMacro((*_state).strval, b']' as c_char);

    JSON_SUCCESS
}

unsafe extern "C" fn sn_object_field_start(
    state: *mut c_void,
    fname: *mut c_char,
    isnull: bool,
) -> JsonParseErrorType {
    let _state: *mut StripnullState = state as *mut StripnullState;

    if isnull {
        /*
         * The next thing must be a scalar or isnull couldn't be true, so
         * there is no danger of this state being carried down into a nested
         * object or array. The flag will be reset in the scalar action.
         */
        (*_state).skip_next_null = true;
        return JSON_SUCCESS;
    }

    if *(*(*_state).strval)
        .data
        .offset(((*(*_state).strval).len - 1) as isize)
        != b'{' as c_char
    {
        appendStringInfoCharMacro((*_state).strval, b',' as c_char);
    }

    /*
     * Unfortunately we don't have the quoted and escaped string any more, so
     * we have to re-escape it.
     */
    escape_json((*_state).strval, fname);

    appendStringInfoCharMacro((*_state).strval, b':' as c_char);

    JSON_SUCCESS
}

unsafe extern "C" fn sn_array_element_start(
    state: *mut c_void,
    isnull: bool,
) -> JsonParseErrorType {
    let _state: *mut StripnullState = state as *mut StripnullState;

    /* If strip_in_arrays is enabled and this is a null, mark it for skipping */
    if isnull && (*_state).strip_in_arrays {
        (*_state).skip_next_null = true;
        return JSON_SUCCESS;
    }

    /* Only add a comma if this is not the first valid element */
    if (*(*_state).strval).len > 0
        && *(*(*_state).strval)
            .data
            .offset(((*(*_state).strval).len - 1) as isize)
            != b'[' as c_char
    {
        appendStringInfoCharMacro((*_state).strval, b',' as c_char);
    }

    JSON_SUCCESS
}

unsafe extern "C" fn sn_scalar(
    state: *mut c_void,
    token: *mut c_char,
    tokentype: JsonTokenType,
) -> JsonParseErrorType {
    let _state: *mut StripnullState = state as *mut StripnullState;

    if (*_state).skip_next_null {
        Assert!(tokentype == JSON_TOKEN_NULL);
        (*_state).skip_next_null = false;
        return JSON_SUCCESS;
    }

    if tokentype == JSON_TOKEN_STRING {
        escape_json((*_state).strval, token);
    } else {
        appendStringInfoString((*_state).strval, token);
    }

    JSON_SUCCESS
}

/*
 * SQL function json_strip_nulls(json) -> json
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_strip_nulls(fcinfo: FunctionCallInfo) -> Datum {
    let json: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let strip_in_arrays: bool = if PG_NARGS(fcinfo) as c_int == 2 {
        PG_GETARG_BOOL(fcinfo, 1)
    } else {
        false
    };
    let state: *mut StripnullState;
    let mut strbuf = MaybeUninit::<StringInfoData>::uninit();
    let mut lex = MaybeUninit::<JsonLexContext>::uninit();
    let sem: *mut JsonSemAction;

    state = palloc0_object::<StripnullState>();
    sem = palloc0_object::<JsonSemAction>();
    initStringInfo(strbuf.as_mut_ptr());

    (*state).lex = makeJsonLexContext(lex.as_mut_ptr(), json, true);
    (*state).strval = strbuf.as_mut_ptr();
    (*state).skip_next_null = false;
    (*state).strip_in_arrays = strip_in_arrays;

    (*sem).semstate = state as *mut c_void;
    (*sem).object_start = Some(sn_object_start);
    (*sem).object_end = Some(sn_object_end);
    (*sem).array_start = Some(sn_array_start);
    (*sem).array_end = Some(sn_array_end);
    (*sem).scalar = Some(sn_scalar);
    (*sem).array_element_start = Some(sn_array_element_start);
    (*sem).object_field_start = Some(sn_object_field_start);

    pg_parse_json_or_ereport(lex.as_mut_ptr(), sem);

    PointerGetDatum(cstring_to_text_with_len(
        (*(*state).strval).data,
        (*(*state).strval).len,
    ))
}

/*
 * SQL function jsonb_strip_nulls(jsonb, bool) -> jsonb
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_strip_nulls(fcinfo: FunctionCallInfo) -> Datum {
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let mut strip_in_arrays: bool = false;
    let mut it: *mut JsonbIterator;
    let mut parseState: JsonbInState = zeroed();
    let mut v = MaybeUninit::<JsonbValue>::uninit();
    let mut k = MaybeUninit::<JsonbValue>::uninit();
    let mut type_: JsonbIteratorToken;
    let mut last_was_key: bool = false;

    if PG_NARGS(fcinfo) as c_int == 2 {
        strip_in_arrays = PG_GETARG_BOOL(fcinfo, 1);
    }

    if JB_ROOT_IS_SCALAR(jb) {
        return PointerGetDatum(jb);
    }

    it = JsonbIteratorInit(&raw mut (*jb).root);

    loop {
        type_ = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), false);
        if type_ == WJB_DONE {
            break;
        }

        Assert!(!(type_ == WJB_KEY && last_was_key));

        if type_ == WJB_KEY {
            /* stash the key until we know if it has a null value */
            k = v;
            last_was_key = true;
            continue;
        }

        if last_was_key {
            /* if the last element was a key this one can't be */
            last_was_key = false;

            /* skip this field if value is null */
            if type_ == WJB_VALUE && (*v.as_ptr()).type_ == jbvNull {
                continue;
            }

            /* otherwise, do a delayed push of the key */
            pushJsonbValue(&raw mut parseState, WJB_KEY, k.as_mut_ptr());
        }

        /* if strip_in_arrays is set, also skip null array elements */
        if strip_in_arrays && type_ == WJB_ELEM && (*v.as_ptr()).type_ == jbvNull {
            continue;
        }

        if type_ == WJB_VALUE || type_ == WJB_ELEM {
            pushJsonbValue(&raw mut parseState, type_, v.as_mut_ptr());
        } else {
            pushJsonbValue(&raw mut parseState, type_, null_mut());
        }
    }

    PointerGetDatum(JsonbValueToJsonb(parseState.result))
}

/*
 * SQL function jsonb_pretty (jsonb)
 *
 * Pretty-printed text for the jsonb
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_pretty(fcinfo: FunctionCallInfo) -> Datum {
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let mut str = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(str.as_mut_ptr());
    /* VARSIZE() is a Size, converted to int by the call */
    JsonbToCStringIndent(str.as_mut_ptr(), &raw mut (*jb).root, VARSIZE(jb) as c_int);

    PointerGetDatum(cstring_to_text_with_len(
        (*str.as_ptr()).data,
        (*str.as_ptr()).len,
    ))
}

/*
 * SQL function jsonb_concat (jsonb, jsonb)
 *
 * function for || operator
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_concat(fcinfo: FunctionCallInfo) -> Datum {
    let jb1: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let jb2: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 1);
    let mut state: JsonbInState = zeroed();
    let mut it1: *mut JsonbIterator;
    let mut it2: *mut JsonbIterator;

    /*
     * If one of the jsonb is empty, just return the other if it's not scalar
     * and both are of the same kind.  If it's a scalar or they are of
     * different kinds we need to perform the concatenation even if one is
     * empty.
     */
    if JB_ROOT_IS_OBJECT(jb1) == JB_ROOT_IS_OBJECT(jb2) {
        if JB_ROOT_COUNT(jb1) == 0 && !JB_ROOT_IS_SCALAR(jb2) {
            return PointerGetDatum(jb2);
        } else if JB_ROOT_COUNT(jb2) == 0 && !JB_ROOT_IS_SCALAR(jb1) {
            return PointerGetDatum(jb1);
        }
    }

    it1 = JsonbIteratorInit(&raw mut (*jb1).root);
    it2 = JsonbIteratorInit(&raw mut (*jb2).root);

    IteratorConcat(&raw mut it1, &raw mut it2, &raw mut state);

    PointerGetDatum(JsonbValueToJsonb(state.result))
}

/*
 * SQL function jsonb_delete (jsonb, text)
 *
 * return a copy of the jsonb with the indicated item
 * removed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_delete(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(jsonb_delete);
    let in_: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let key: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let keyptr: *mut c_char = VARDATA_ANY(key);
    /* the Size is converted to int by the initialization */
    let keylen: c_int = VARSIZE_ANY_EXHDR(key) as c_int;
    let mut pstate: JsonbInState = zeroed();
    let mut it: *mut JsonbIterator;
    let mut v = MaybeUninit::<JsonbValue>::uninit();
    let mut skipNested: bool = false;
    let mut r: JsonbIteratorToken;

    if JB_ROOT_IS_SCALAR(in_) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot delete from scalar")
        );
    }

    if JB_ROOT_COUNT(in_) == 0 {
        return PointerGetDatum(in_);
    }

    it = JsonbIteratorInit(&raw mut (*in_).root);

    loop {
        r = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), skipNested);
        if r == WJB_DONE {
            break;
        }

        skipNested = true;

        /* the int length is converted to size_t for memcmp() */
        if (r == WJB_ELEM || r == WJB_KEY)
            && ((*v.as_ptr()).type_ == jbvString
                && keylen == (*v.as_ptr()).val.string.len
                && memcmp(
                    keyptr as *const c_void,
                    (*v.as_ptr()).val.string.val as *const c_void,
                    keylen as Size,
                ) == 0)
        {
            /* skip corresponding value as well */
            if r == WJB_KEY {
                let _ = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), true);
            }

            continue;
        }

        pushJsonbValue(
            &raw mut pstate,
            r,
            if r < WJB_BEGIN_ARRAY {
                v.as_mut_ptr()
            } else {
                null_mut()
            },
        );
    }

    PointerGetDatum(JsonbValueToJsonb(pstate.result))
}

/*
 * SQL function jsonb_delete (jsonb, variadic text[])
 *
 * return a copy of the jsonb with the indicated items
 * removed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_delete_array(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(jsonb_delete_array);
    let in_: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let keys: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 1);
    /* the next three are filled in by deconstruct_array_builtin() */
    let mut keys_elems: *mut Datum = null_mut();
    let mut keys_nulls: *mut bool = null_mut();
    let mut keys_len: c_int = 0;
    let mut pstate: JsonbInState = zeroed();
    let mut it: *mut JsonbIterator;
    let mut v = MaybeUninit::<JsonbValue>::uninit();
    let mut skipNested: bool = false;
    let mut r: JsonbIteratorToken;

    if ARR_NDIM(keys) > 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
            errmsg!("wrong number of array subscripts")
        );
    }

    if JB_ROOT_IS_SCALAR(in_) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot delete from scalar")
        );
    }

    if JB_ROOT_COUNT(in_) == 0 {
        return PointerGetDatum(in_);
    }

    deconstruct_array_builtin(
        keys,
        TEXTOID as Oid,
        &raw mut keys_elems,
        &raw mut keys_nulls,
        &raw mut keys_len,
    );

    if keys_len == 0 {
        return PointerGetDatum(in_);
    }

    it = JsonbIteratorInit(&raw mut (*in_).root);

    loop {
        r = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), skipNested);
        if r == WJB_DONE {
            break;
        }

        skipNested = true;

        if (r == WJB_ELEM || r == WJB_KEY) && (*v.as_ptr()).type_ == jbvString {
            let mut i: c_int;
            let mut found: bool = false;

            i = 0;
            while i < keys_len {
                let keyptr: *mut c_char;
                let keylen: c_int;

                if *keys_nulls.offset(i as isize) {
                    i += 1;
                    continue;
                }

                /* We rely on the array elements not being toasted */
                keyptr = VARDATA_ANY(DatumGetPointer(*keys_elems.offset(i as isize)));
                /* the Size is converted to int by the assignment */
                keylen =
                    VARSIZE_ANY_EXHDR(DatumGetPointer(*keys_elems.offset(i as isize))) as c_int;
                /* the int length is converted to size_t for memcmp() */
                if keylen == (*v.as_ptr()).val.string.len
                    && memcmp(
                        keyptr as *const c_void,
                        (*v.as_ptr()).val.string.val as *const c_void,
                        keylen as Size,
                    ) == 0
                {
                    found = true;
                    break;
                }
                i += 1;
            }
            if found {
                /* skip corresponding value as well */
                if r == WJB_KEY {
                    let _ = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), true);
                }

                continue;
            }
        }

        pushJsonbValue(
            &raw mut pstate,
            r,
            if r < WJB_BEGIN_ARRAY {
                v.as_mut_ptr()
            } else {
                null_mut()
            },
        );
    }

    PointerGetDatum(JsonbValueToJsonb(pstate.result))
}

/*
 * SQL function jsonb_delete (jsonb, int)
 *
 * return a copy of the jsonb with the indicated item
 * removed. Negative int means count back from the
 * end of the items.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_delete_idx(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(jsonb_delete_idx);
    let in_: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let mut idx: c_int = PG_GETARG_INT32(fcinfo, 1);
    let mut pstate: JsonbInState = zeroed();
    let mut it: *mut JsonbIterator;
    let mut i: uint32 = 0;
    let n: uint32;
    let mut v = MaybeUninit::<JsonbValue>::uninit();
    let mut r: JsonbIteratorToken;

    if JB_ROOT_IS_SCALAR(in_) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot delete from scalar")
        );
    }

    if JB_ROOT_IS_OBJECT(in_) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot delete from object using integer index")
        );
    }

    if JB_ROOT_COUNT(in_) == 0 {
        return PointerGetDatum(in_);
    }

    it = JsonbIteratorInit(&raw mut (*in_).root);

    r = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), false);
    Assert!(r == WJB_BEGIN_ARRAY);
    /* the int count is converted to uint32 by the assignment */
    n = (*v.as_ptr()).val.array.nElems as uint32;

    if idx < 0 {
        if pg_abs_s32(idx) > n {
            /* the uint32 is converted to int by the assignment */
            idx = n as c_int;
        } else {
            /* uint32 + int: computed in uint32, converted back to int */
            idx = n.wrapping_add(idx as uint32) as c_int;
        }
    }

    /* int >= uint32: the int is converted to uint32 */
    if idx as uint32 >= n {
        return PointerGetDatum(in_);
    }

    pushJsonbValue(&raw mut pstate, r, null_mut());

    loop {
        r = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), true);
        if r == WJB_DONE {
            break;
        }

        if r == WJB_ELEM {
            /* uint32 == int: the int is converted to uint32 */
            let cur: uint32 = i;
            i = i.wrapping_add(1);
            if cur == idx as uint32 {
                continue;
            }
        }

        pushJsonbValue(
            &raw mut pstate,
            r,
            if r < WJB_BEGIN_ARRAY {
                v.as_mut_ptr()
            } else {
                null_mut()
            },
        );
    }

    PointerGetDatum(JsonbValueToJsonb(pstate.result))
}

/*
 * SQL function jsonb_set(jsonb, text[], jsonb, boolean)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_set(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(jsonb_set);
    let in_: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let path: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 1);
    let newjsonb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 2);
    let mut newval = MaybeUninit::<JsonbValue>::uninit();
    let create: bool = PG_GETARG_BOOL(fcinfo, 3);
    /* the next three are filled in by deconstruct_array_builtin() */
    let mut path_elems: *mut Datum = null_mut();
    let mut path_nulls: *mut bool = null_mut();
    let mut path_len: c_int = 0;
    let mut it: *mut JsonbIterator;
    let mut st: JsonbInState = zeroed();

    JsonbToJsonbValue(newjsonb, newval.as_mut_ptr());

    if ARR_NDIM(path) > 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
            errmsg!("wrong number of array subscripts")
        );
    }

    if JB_ROOT_IS_SCALAR(in_) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot set path in scalar")
        );
    }

    if JB_ROOT_COUNT(in_) == 0 && !create {
        return PointerGetDatum(in_);
    }

    deconstruct_array_builtin(
        path,
        TEXTOID as Oid,
        &raw mut path_elems,
        &raw mut path_nulls,
        &raw mut path_len,
    );

    if path_len == 0 {
        return PointerGetDatum(in_);
    }

    it = JsonbIteratorInit(&raw mut (*in_).root);

    setPath(
        &raw mut it,
        path_elems,
        path_nulls,
        path_len,
        &raw mut st,
        0,
        newval.as_mut_ptr(),
        if create {
            JB_PATH_CREATE
        } else {
            JB_PATH_REPLACE
        },
    );

    PointerGetDatum(JsonbValueToJsonb(st.result))
}

/*
 * SQL function jsonb_set_lax(jsonb, text[], jsonb, boolean, text)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_set_lax(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(jsonb_set_lax);
    let handle_null: *mut text;
    let handle_val: *mut c_char;

    if PG_ARGISNULL(fcinfo, 0) || PG_ARGISNULL(fcinfo, 1) || PG_ARGISNULL(fcinfo, 3) {
        PG_RETURN_NULL!(fcinfo);
    }

    /* could happen if they pass in an explicit NULL */
    if PG_ARGISNULL(fcinfo, 4) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "null_value_treatment must be \"delete_key\", \"return_target\", \"use_json_null\", or \"raise_exception\""
            )
        );
    }

    /* if the new value isn't an SQL NULL just call jsonb_set */
    if !PG_ARGISNULL(fcinfo, 2) {
        return jsonb_set(fcinfo);
    }

    handle_null = PG_GETARG_TEXT_P(fcinfo, 4);
    handle_val = text_to_cstring(handle_null);

    if strcmp(handle_val, c"raise_exception".as_ptr()) == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
            errmsg!("JSON value must not be null"),
            errdetail!("Exception was raised because null_value_treatment is \"raise_exception\"."),
            errhint!(
                "To avoid, either change the null_value_treatment argument or ensure that an SQL NULL is not passed."
            )
        );
        /* the C's "return (Datum) 0; silence stupider compilers" is unreachable */
    } else if strcmp(handle_val, c"use_json_null".as_ptr()) == 0 {
        let newval: Datum;

        newval = DirectFunctionCall1(jsonb_in, CStringGetDatum(c"null".as_ptr()));

        return DirectFunctionCall4(
            jsonb_set,
            PG_GETARG_DATUM(fcinfo, 0),
            PG_GETARG_DATUM(fcinfo, 1),
            newval,
            PG_GETARG_DATUM(fcinfo, 3),
        );
    } else if strcmp(handle_val, c"delete_key".as_ptr()) == 0 {
        return jsonb_delete_path(fcinfo);
    } else if strcmp(handle_val, c"return_target".as_ptr()) == 0 {
        let in_: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);

        return PointerGetDatum(in_);
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "null_value_treatment must be \"delete_key\", \"return_target\", \"use_json_null\", or \"raise_exception\""
            )
        );
        /* the C's "return (Datum) 0; silence stupider compilers" is unreachable */
    }
}

/*
 * SQL function jsonb_delete_path(jsonb, text[])
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_delete_path(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(jsonb_delete_path);
    let in_: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let path: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 1);
    /* the next three are filled in by deconstruct_array_builtin() */
    let mut path_elems: *mut Datum = null_mut();
    let mut path_nulls: *mut bool = null_mut();
    let mut path_len: c_int = 0;
    let mut it: *mut JsonbIterator;
    let mut st: JsonbInState = zeroed();

    if ARR_NDIM(path) > 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
            errmsg!("wrong number of array subscripts")
        );
    }

    if JB_ROOT_IS_SCALAR(in_) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot delete path in scalar")
        );
    }

    if JB_ROOT_COUNT(in_) == 0 {
        return PointerGetDatum(in_);
    }

    deconstruct_array_builtin(
        path,
        TEXTOID as Oid,
        &raw mut path_elems,
        &raw mut path_nulls,
        &raw mut path_len,
    );

    if path_len == 0 {
        return PointerGetDatum(in_);
    }

    it = JsonbIteratorInit(&raw mut (*in_).root);

    setPath(
        &raw mut it,
        path_elems,
        path_nulls,
        path_len,
        &raw mut st,
        0,
        null_mut(),
        JB_PATH_DELETE,
    );

    PointerGetDatum(JsonbValueToJsonb(st.result))
}

/*
 * SQL function jsonb_insert(jsonb, text[], jsonb, boolean)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_insert(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(jsonb_insert);
    let in_: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let path: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 1);
    let newjsonb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 2);
    let mut newval = MaybeUninit::<JsonbValue>::uninit();
    let after: bool = PG_GETARG_BOOL(fcinfo, 3);
    /* the next three are filled in by deconstruct_array_builtin() */
    let mut path_elems: *mut Datum = null_mut();
    let mut path_nulls: *mut bool = null_mut();
    let mut path_len: c_int = 0;
    let mut it: *mut JsonbIterator;
    let mut st: JsonbInState = zeroed();

    JsonbToJsonbValue(newjsonb, newval.as_mut_ptr());

    if ARR_NDIM(path) > 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
            errmsg!("wrong number of array subscripts")
        );
    }

    if JB_ROOT_IS_SCALAR(in_) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("cannot set path in scalar")
        );
    }

    deconstruct_array_builtin(
        path,
        TEXTOID as Oid,
        &raw mut path_elems,
        &raw mut path_nulls,
        &raw mut path_len,
    );

    if path_len == 0 {
        return PointerGetDatum(in_);
    }

    it = JsonbIteratorInit(&raw mut (*in_).root);

    setPath(
        &raw mut it,
        path_elems,
        path_nulls,
        path_len,
        &raw mut st,
        0,
        newval.as_mut_ptr(),
        if after {
            JB_PATH_INSERT_AFTER
        } else {
            JB_PATH_INSERT_BEFORE
        },
    );

    PointerGetDatum(JsonbValueToJsonb(st.result))
}

/*
 * Iterate over all jsonb objects and merge them into one.
 * The logic of this function copied from the same hstore function,
 * except the case, when it1 & it2 represents jbvObject.
 * In that case we just append the content of it2 to it1 without any
 * verifications.
 */
unsafe fn IteratorConcat(
    it1: *mut *mut JsonbIterator,
    it2: *mut *mut JsonbIterator,
    state: *mut JsonbInState,
) {
    let mut v1 = MaybeUninit::<JsonbValue>::uninit();
    let mut v2 = MaybeUninit::<JsonbValue>::uninit();
    let mut r1: JsonbIteratorToken;
    let mut r2: JsonbIteratorToken;
    let rk1: JsonbIteratorToken;
    let rk2: JsonbIteratorToken;

    rk1 = JsonbIteratorNext(it1, v1.as_mut_ptr(), false);
    rk2 = JsonbIteratorNext(it2, v2.as_mut_ptr(), false);

    /*
     * JsonbIteratorNext reports raw scalars as if they were single-element
     * arrays; hence we only need consider "object" and "array" cases here.
     */
    if rk1 == WJB_BEGIN_OBJECT && rk2 == WJB_BEGIN_OBJECT {
        /*
         * Both inputs are objects.
         *
         * Append all the tokens from v1 to res, except last WJB_END_OBJECT
         * (because res will not be finished yet).
         */
        pushJsonbValue(state, rk1, null_mut());
        loop {
            r1 = JsonbIteratorNext(it1, v1.as_mut_ptr(), true);
            if r1 == WJB_END_OBJECT {
                break;
            }
            pushJsonbValue(state, r1, v1.as_mut_ptr());
        }

        /*
         * Append all the tokens from v2 to res, including last WJB_END_OBJECT
         * (the concatenation will be completed).  Any duplicate keys will
         * automatically override the value from the first object.
         */
        loop {
            r2 = JsonbIteratorNext(it2, v2.as_mut_ptr(), true);
            if r2 == WJB_DONE {
                break;
            }
            pushJsonbValue(
                state,
                r2,
                if r2 != WJB_END_OBJECT {
                    v2.as_mut_ptr()
                } else {
                    null_mut()
                },
            );
        }
    } else if rk1 == WJB_BEGIN_ARRAY && rk2 == WJB_BEGIN_ARRAY {
        /*
         * Both inputs are arrays.
         */
        pushJsonbValue(state, rk1, null_mut());

        loop {
            r1 = JsonbIteratorNext(it1, v1.as_mut_ptr(), true);
            if r1 == WJB_END_ARRAY {
                break;
            }
            Assert!(r1 == WJB_ELEM);
            pushJsonbValue(state, r1, v1.as_mut_ptr());
        }

        loop {
            r2 = JsonbIteratorNext(it2, v2.as_mut_ptr(), true);
            if r2 == WJB_END_ARRAY {
                break;
            }
            Assert!(r2 == WJB_ELEM);
            pushJsonbValue(state, WJB_ELEM, v2.as_mut_ptr());
        }

        pushJsonbValue(state, WJB_END_ARRAY, null_mut() /* signal to sort */);
    } else if rk1 == WJB_BEGIN_OBJECT {
        /*
         * We have object || array.
         */
        Assert!(rk2 == WJB_BEGIN_ARRAY);

        pushJsonbValue(state, WJB_BEGIN_ARRAY, null_mut());

        pushJsonbValue(state, WJB_BEGIN_OBJECT, null_mut());
        loop {
            r1 = JsonbIteratorNext(it1, v1.as_mut_ptr(), true);
            if r1 == WJB_DONE {
                break;
            }
            pushJsonbValue(
                state,
                r1,
                if r1 != WJB_END_OBJECT {
                    v1.as_mut_ptr()
                } else {
                    null_mut()
                },
            );
        }

        loop {
            r2 = JsonbIteratorNext(it2, v2.as_mut_ptr(), true);
            if r2 == WJB_DONE {
                break;
            }
            pushJsonbValue(
                state,
                r2,
                if r2 != WJB_END_ARRAY {
                    v2.as_mut_ptr()
                } else {
                    null_mut()
                },
            );
        }
    } else {
        /*
         * We have array || object.
         */
        Assert!(rk1 == WJB_BEGIN_ARRAY);
        Assert!(rk2 == WJB_BEGIN_OBJECT);

        pushJsonbValue(state, WJB_BEGIN_ARRAY, null_mut());

        loop {
            r1 = JsonbIteratorNext(it1, v1.as_mut_ptr(), true);
            if r1 == WJB_END_ARRAY {
                break;
            }
            pushJsonbValue(state, r1, v1.as_mut_ptr());
        }

        pushJsonbValue(state, WJB_BEGIN_OBJECT, null_mut());
        loop {
            r2 = JsonbIteratorNext(it2, v2.as_mut_ptr(), true);
            if r2 == WJB_DONE {
                break;
            }
            pushJsonbValue(
                state,
                r2,
                if r2 != WJB_END_OBJECT {
                    v2.as_mut_ptr()
                } else {
                    null_mut()
                },
            );
        }

        pushJsonbValue(state, WJB_END_ARRAY, null_mut());
    }
}

/*
 * Do most of the heavy work for jsonb_set/jsonb_insert
 *
 * If JB_PATH_DELETE bit is set in op_type, the element is to be removed.
 *
 * If any bit mentioned in JB_PATH_CREATE_OR_INSERT is set in op_type,
 * we create the new value if the key or array index does not exist.
 *
 * Bits JB_PATH_INSERT_BEFORE and JB_PATH_INSERT_AFTER in op_type
 * behave as JB_PATH_CREATE if new value is inserted in JsonbObject.
 *
 * If JB_PATH_FILL_GAPS bit is set, this will change an assignment logic in
 * case if target is an array. The assignment index will not be restricted by
 * number of elements in the array, and if there are any empty slots between
 * last element of the array and a new one they will be filled with nulls. If
 * the index is negative, it still will be considered an index from the end
 * of the array. Of a part of the path is not present and this part is more
 * than just one last element, this flag will instruct to create the whole
 * chain of corresponding objects and insert the value.
 *
 * JB_PATH_CONSISTENT_POSITION for an array indicates that the caller wants to
 * keep values with fixed indices. Indices for existing elements could be
 * changed (shifted forward) in case if the array is prepended with a new value
 * and a negative index out of the range, so this behavior will be prevented
 * and return an error.
 *
 * All path elements before the last must already exist
 * whatever bits in op_type are set, or nothing is done.
 */
/* the C's `level <= path_len - 1` is kept */
#[allow(clippy::int_plus_one)]
#[allow(clippy::too_many_arguments)]
unsafe fn setPath(
    it: *mut *mut JsonbIterator,
    path_elems: *const Datum,
    path_nulls: *const bool,
    path_len: c_int,
    st: *mut JsonbInState,
    level: c_int,
    newval: *mut JsonbValue,
    op_type: c_int,
) {
    pg_func!(setPath);
    let mut v = MaybeUninit::<JsonbValue>::uninit();
    let mut r: JsonbIteratorToken;

    check_stack_depth();

    if *path_nulls.offset(level as isize) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
            errmsg!("path element at position %d is null", level + 1)
        );
    }

    r = JsonbIteratorNext(it, v.as_mut_ptr(), false);

    match r {
        WJB_BEGIN_ARRAY => {
            /*
             * If instructed complain about attempts to replace within a raw
             * scalar value. This happens even when current level is equal to
             * path_len, because the last path key should also correspond to
             * an object or an array, not raw scalar.
             */
            if (op_type & JB_PATH_FILL_GAPS) != 0
                && (level <= path_len - 1)
                && (*v.as_ptr()).val.array.rawScalar
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("cannot replace existing key"),
                    errdetail!(
                        "The path assumes key is a composite object, but it is a scalar value."
                    )
                );
            }

            pushJsonbValue(st, r, null_mut());
            /* the int count is converted to uint32 by the call */
            setPathArray(
                it,
                path_elems,
                path_nulls,
                path_len,
                st,
                level,
                newval,
                (*v.as_ptr()).val.array.nElems as uint32,
                op_type,
            );
            r = JsonbIteratorNext(it, v.as_mut_ptr(), false);
            Assert!(r == WJB_END_ARRAY);
            pushJsonbValue(st, r, null_mut());
        }
        WJB_BEGIN_OBJECT => {
            pushJsonbValue(st, r, null_mut());
            /* the int count is converted to uint32 by the call */
            setPathObject(
                it,
                path_elems,
                path_nulls,
                path_len,
                st,
                level,
                newval,
                (*v.as_ptr()).val.object.nPairs as uint32,
                op_type,
            );
            r = JsonbIteratorNext(it, v.as_mut_ptr(), true);
            Assert!(r == WJB_END_OBJECT);
            pushJsonbValue(st, r, null_mut());
        }
        WJB_ELEM | WJB_VALUE => {
            /*
             * If instructed complain about attempts to replace within a
             * scalar value. This happens even when current level is equal to
             * path_len, because the last path key should also correspond to
             * an object or an array, not an element or value.
             */
            if (op_type & JB_PATH_FILL_GAPS) != 0 && (level <= path_len - 1) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("cannot replace existing key"),
                    errdetail!(
                        "The path assumes key is a composite object, but it is a scalar value."
                    )
                );
            }

            pushJsonbValue(st, r, v.as_mut_ptr());
        }
        _ => {
            elog!(ERROR, "unrecognized iterator result: %d", r as c_int);
        }
    }
}

/*
 * Object walker for setPath
 */
#[allow(clippy::too_many_arguments)]
unsafe fn setPathObject(
    it: *mut *mut JsonbIterator,
    path_elems: *const Datum,
    path_nulls: *const bool,
    path_len: c_int,
    st: *mut JsonbInState,
    level: c_int,
    newval: *mut JsonbValue,
    npairs: uint32,
    op_type: c_int,
) {
    pg_func!(setPathObject);
    let mut pathelem: *mut text = null_mut();
    let mut i: c_int;
    let mut k = MaybeUninit::<JsonbValue>::uninit();
    let mut v = MaybeUninit::<JsonbValue>::uninit();
    let mut done: bool = false;

    if level >= path_len || *path_nulls.offset(level as isize) {
        done = true;
    } else {
        /* The path Datum could be toasted, in which case we must detoast it */
        pathelem = DatumGetTextPP(*path_elems.offset(level as isize));
    }

    /* empty object is a special case for create */
    if (npairs == 0) && (op_type & JB_PATH_CREATE_OR_INSERT) != 0 && (level == path_len - 1) {
        /* only the type and the string are set, as in the C */
        let mut newkey: JsonbValue = zeroed();

        newkey.type_ = jbvString;
        newkey.val.string.val = VARDATA_ANY(pathelem);
        /* the Size is converted to int by the assignment */
        newkey.val.string.len = VARSIZE_ANY_EXHDR(pathelem) as c_int;

        pushJsonbValue(st, WJB_KEY, &raw mut newkey);
        pushJsonbValue(st, WJB_VALUE, newval);
    }

    i = 0;
    /* int < uint32: the int is converted to uint32 */
    while (i as uint32) < npairs {
        let mut r: JsonbIteratorToken = JsonbIteratorNext(it, k.as_mut_ptr(), true);

        Assert!(r == WJB_KEY);

        /*
         * int == size_t: the int is converted to size_t; the int length is
         * converted to size_t for memcmp()
         */
        if !done
            && (*k.as_ptr()).val.string.len as Size == VARSIZE_ANY_EXHDR(pathelem)
            && memcmp(
                (*k.as_ptr()).val.string.val as *const c_void,
                VARDATA_ANY(pathelem) as *const c_void,
                (*k.as_ptr()).val.string.len as Size,
            ) == 0
        {
            done = true;

            if level == path_len - 1 {
                /*
                 * called from jsonb_insert(), it forbids redefining an
                 * existing value
                 */
                if (op_type & (JB_PATH_INSERT_BEFORE | JB_PATH_INSERT_AFTER)) != 0 {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                        errmsg!("cannot replace existing key"),
                        errhint!("Try using the function jsonb_set to replace key value.")
                    );
                }

                r = JsonbIteratorNext(it, v.as_mut_ptr(), true); /* skip value */
                let _ = r; /* not read again, as in the C */
                if (op_type & JB_PATH_DELETE) == 0 {
                    pushJsonbValue(st, WJB_KEY, k.as_mut_ptr());
                    pushJsonbValue(st, WJB_VALUE, newval);
                }
            } else {
                pushJsonbValue(st, r, k.as_mut_ptr());
                setPath(
                    it,
                    path_elems,
                    path_nulls,
                    path_len,
                    st,
                    level + 1,
                    newval,
                    op_type,
                );
            }
        } else {
            /* int == uint32: the int is converted to uint32 */
            if (op_type & JB_PATH_CREATE_OR_INSERT) != 0
                && !done
                && level == path_len - 1
                && i as uint32 == npairs.wrapping_sub(1)
            {
                /* only the type and the string are set, as in the C */
                let mut newkey: JsonbValue = zeroed();

                newkey.type_ = jbvString;
                newkey.val.string.val = VARDATA_ANY(pathelem);
                /* the Size is converted to int by the assignment */
                newkey.val.string.len = VARSIZE_ANY_EXHDR(pathelem) as c_int;

                pushJsonbValue(st, WJB_KEY, &raw mut newkey);
                pushJsonbValue(st, WJB_VALUE, newval);
            }

            pushJsonbValue(st, r, k.as_mut_ptr());
            r = JsonbIteratorNext(it, v.as_mut_ptr(), false);
            pushJsonbValue(
                st,
                r,
                if r < WJB_BEGIN_ARRAY {
                    v.as_mut_ptr()
                } else {
                    null_mut()
                },
            );
            if r == WJB_BEGIN_ARRAY || r == WJB_BEGIN_OBJECT {
                let mut walking_level: c_int = 1;

                while walking_level != 0 {
                    r = JsonbIteratorNext(it, v.as_mut_ptr(), false);

                    if r == WJB_BEGIN_ARRAY || r == WJB_BEGIN_OBJECT {
                        walking_level += 1;
                    }
                    if r == WJB_END_ARRAY || r == WJB_END_OBJECT {
                        walking_level -= 1;
                    }

                    pushJsonbValue(
                        st,
                        r,
                        if r < WJB_BEGIN_ARRAY {
                            v.as_mut_ptr()
                        } else {
                            null_mut()
                        },
                    );
                }
            }
        }
        i += 1;
    }

    /*--
     * If we got here there are only few possibilities:
     * - no target path was found, and an open object with some keys/values was
     *   pushed into the state
     * - an object is empty, only WJB_BEGIN_OBJECT is pushed
     *
     * In both cases if instructed to create the path when not present,
     * generate the whole chain of empty objects and insert the new value
     * there.
     */
    if !done && (op_type & JB_PATH_FILL_GAPS) != 0 && (level < path_len - 1) {
        /* only the type and the string are set, as in the C */
        let mut newkey: JsonbValue = zeroed();

        newkey.type_ = jbvString;
        newkey.val.string.val = VARDATA_ANY(pathelem);
        /* the Size is converted to int by the assignment */
        newkey.val.string.len = VARSIZE_ANY_EXHDR(pathelem) as c_int;

        pushJsonbValue(st, WJB_KEY, &raw mut newkey);
        push_path(st, level, path_elems, path_nulls, path_len, newval);

        /* Result is closed with WJB_END_OBJECT outside of this function */
    }
}

/*
 * Array walker for setPath
 */
#[allow(clippy::too_many_arguments)]
unsafe fn setPathArray(
    it: *mut *mut JsonbIterator,
    path_elems: *const Datum,
    path_nulls: *const bool,
    path_len: c_int,
    st: *mut JsonbInState,
    level: c_int,
    newval: *mut JsonbValue,
    nelems: uint32,
    op_type: c_int,
) {
    pg_func!(setPathArray);
    let mut v = MaybeUninit::<JsonbValue>::uninit();
    let mut idx: c_int;
    let mut i: c_int;
    let mut done: bool = false;

    /* pick correct index */
    if level < path_len && !*path_nulls.offset(level as isize) {
        let c: *mut c_char = TextDatumGetCString(*path_elems.offset(level as isize));
        /* set by strtoint() */
        let mut badp: *mut c_char = null_mut();

        *errno() = 0;
        idx = strtoint(c, &raw mut badp, 10);
        if badp == c || *badp != b'\0' as c_char || *errno() != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!(
                    "path element at position %d is not an integer: \"%s\"",
                    level + 1,
                    c
                )
            );
        }
    } else {
        /* the uint32 is converted to int by the assignment */
        idx = nelems as c_int;
    }

    if idx < 0 {
        if pg_abs_s32(idx) > nelems {
            /*
             * If asked to keep elements position consistent, it's not allowed
             * to prepend the array.
             */
            if (op_type & JB_PATH_CONSISTENT_POSITION) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "path element at position %d is out of range: %d",
                        level + 1,
                        idx
                    )
                );
            } else {
                idx = PG_INT32_MIN;
            }
        } else {
            /* uint32 + int: computed in uint32, converted back to int */
            idx = nelems.wrapping_add(idx as uint32) as c_int;
        }
    }

    /*
     * Filling the gaps means there are no limits on the positive index are
     * imposed, we can set any element. Otherwise limit the index by nelems.
     */
    if (op_type & JB_PATH_FILL_GAPS) == 0 {
        /* int > uint32: the int is converted to uint32 */
        if idx > 0 && idx as uint32 > nelems {
            /* the uint32 is converted to int by the assignment */
            idx = nelems as c_int;
        }
    }

    /*
     * if we're creating, and idx == INT_MIN, we prepend the new value to the
     * array also if the array is empty - in which case we don't really care
     * what the idx value is
     */
    if (idx == INT_MIN || nelems == 0)
        && (level == path_len - 1)
        && (op_type & JB_PATH_CREATE_OR_INSERT) != 0
    {
        Assert!(!newval.is_null());

        if (op_type & JB_PATH_FILL_GAPS) != 0 && nelems == 0 && idx > 0 {
            push_null_elements(st, idx);
        }

        pushJsonbValue(st, WJB_ELEM, newval);

        done = true;
    }

    /* iterate over the array elements */
    i = 0;
    /* int < uint32: the int is converted to uint32 */
    while (i as uint32) < nelems {
        let mut r: JsonbIteratorToken;

        if i == idx && level < path_len {
            done = true;

            if level == path_len - 1 {
                r = JsonbIteratorNext(it, v.as_mut_ptr(), true); /* skip */

                if (op_type & (JB_PATH_INSERT_BEFORE | JB_PATH_CREATE)) != 0 {
                    pushJsonbValue(st, WJB_ELEM, newval);
                }

                /*
                 * We should keep current value only in case of
                 * JB_PATH_INSERT_BEFORE or JB_PATH_INSERT_AFTER because
                 * otherwise it should be deleted or replaced
                 */
                if (op_type & (JB_PATH_INSERT_AFTER | JB_PATH_INSERT_BEFORE)) != 0 {
                    pushJsonbValue(st, r, v.as_mut_ptr());
                }

                if (op_type & (JB_PATH_INSERT_AFTER | JB_PATH_REPLACE)) != 0 {
                    pushJsonbValue(st, WJB_ELEM, newval);
                }
            } else {
                setPath(
                    it,
                    path_elems,
                    path_nulls,
                    path_len,
                    st,
                    level + 1,
                    newval,
                    op_type,
                );
            }
        } else {
            r = JsonbIteratorNext(it, v.as_mut_ptr(), false);

            pushJsonbValue(
                st,
                r,
                if r < WJB_BEGIN_ARRAY {
                    v.as_mut_ptr()
                } else {
                    null_mut()
                },
            );

            if r == WJB_BEGIN_ARRAY || r == WJB_BEGIN_OBJECT {
                let mut walking_level: c_int = 1;

                while walking_level != 0 {
                    r = JsonbIteratorNext(it, v.as_mut_ptr(), false);

                    if r == WJB_BEGIN_ARRAY || r == WJB_BEGIN_OBJECT {
                        walking_level += 1;
                    }
                    if r == WJB_END_ARRAY || r == WJB_END_OBJECT {
                        walking_level -= 1;
                    }

                    pushJsonbValue(
                        st,
                        r,
                        if r < WJB_BEGIN_ARRAY {
                            v.as_mut_ptr()
                        } else {
                            null_mut()
                        },
                    );
                }
            }
        }
        i += 1;
    }

    if (op_type & JB_PATH_CREATE_OR_INSERT) != 0 && !done && level == path_len - 1 {
        /*
         * If asked to fill the gaps, idx could be bigger than nelems, so
         * prepend the new element with nulls if that's the case.
         */
        /*
         * int > uint32: the int is converted to uint32; int - uint32:
         * computed in uint32, converted to int by the call
         */
        if (op_type & JB_PATH_FILL_GAPS) != 0 && idx as uint32 > nelems {
            push_null_elements(st, (idx as uint32).wrapping_sub(nelems) as c_int);
        }

        pushJsonbValue(st, WJB_ELEM, newval);
        done = true;
    }

    /*--
     * If we got here there are only few possibilities:
     * - no target path was found, and an open array with some keys/values was
     *   pushed into the state
     * - an array is empty, only WJB_BEGIN_ARRAY is pushed
     *
     * In both cases if instructed to create the path when not present,
     * generate the whole chain of empty objects and insert the new value
     * there.
     */
    if !done && (op_type & JB_PATH_FILL_GAPS) != 0 && (level < path_len - 1) {
        if idx > 0 {
            /* int - uint32: computed in uint32, converted to int by the call */
            push_null_elements(st, (idx as uint32).wrapping_sub(nelems) as c_int);
        }

        push_path(st, level, path_elems, path_nulls, path_len, newval);

        /* Result is closed with WJB_END_OBJECT outside of this function */
    }
}

/*
 * Parse information about what elements of a jsonb document we want to iterate
 * in functions iterate_json(b)_values. This information is presented in jsonb
 * format, so that it can be easily extended in the future.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parse_jsonb_index_flags(jb: *mut Jsonb) -> uint32 {
    pg_func!(parse_jsonb_index_flags);
    let mut it: *mut JsonbIterator;
    let mut v = MaybeUninit::<JsonbValue>::uninit();
    let mut type_: JsonbIteratorToken;
    let mut flags: uint32 = 0;

    it = JsonbIteratorInit(&raw mut (*jb).root);

    type_ = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), false);

    /*
     * We iterate over array (scalar internally is represented as array, so,
     * we will accept it too) to check all its elements.  Flag names are
     * chosen the same as jsonb_typeof uses.
     */
    if type_ != WJB_BEGIN_ARRAY {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("wrong flag type, only arrays and scalars are allowed")
        );
    }

    loop {
        type_ = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), false);
        if type_ != WJB_ELEM {
            break;
        }

        if (*v.as_ptr()).type_ != jbvString {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("flag array element is not a string"),
                errhint!(
                    "Possible values are: \"string\", \"numeric\", \"boolean\", \"key\", and \"all\"."
                )
            );
        }

        if (*v.as_ptr()).val.string.len == 3
            && pg_strncasecmp((*v.as_ptr()).val.string.val, c"all".as_ptr(), 3) == 0
        {
            flags |= jtiAll;
        } else if (*v.as_ptr()).val.string.len == 3
            && pg_strncasecmp((*v.as_ptr()).val.string.val, c"key".as_ptr(), 3) == 0
        {
            flags |= jtiKey;
        } else if (*v.as_ptr()).val.string.len == 6
            && pg_strncasecmp((*v.as_ptr()).val.string.val, c"string".as_ptr(), 6) == 0
        {
            flags |= jtiString;
        } else if (*v.as_ptr()).val.string.len == 7
            && pg_strncasecmp((*v.as_ptr()).val.string.val, c"numeric".as_ptr(), 7) == 0
        {
            flags |= jtiNumeric;
        } else if (*v.as_ptr()).val.string.len == 7
            && pg_strncasecmp((*v.as_ptr()).val.string.val, c"boolean".as_ptr(), 7) == 0
        {
            flags |= jtiBool;
        } else {
            /* the int length is converted to size_t by the call */
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "wrong flag in flag array: \"%s\"",
                    pnstrdup(
                        (*v.as_ptr()).val.string.val,
                        (*v.as_ptr()).val.string.len as Size
                    )
                ),
                errhint!(
                    "Possible values are: \"string\", \"numeric\", \"boolean\", \"key\", and \"all\"."
                )
            );
        }
    }

    /* expect end of array now */
    if type_ != WJB_END_ARRAY {
        elog!(ERROR, "unexpected end of flag array");
    }

    /* get final WJB_DONE and free iterator */
    type_ = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), false);
    if type_ != WJB_DONE {
        elog!(ERROR, "unexpected end of flag array");
    }

    flags
}

/*
 * Iterate over jsonb values or elements, specified by flags, and pass them
 * together with an iteration state to a specified JsonIterateStringValuesAction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn iterate_jsonb_values(
    jb: *mut Jsonb,
    flags: uint32,
    state: *mut c_void,
    action: JsonIterateStringValuesAction,
) {
    let mut it: *mut JsonbIterator;
    let mut v = MaybeUninit::<JsonbValue>::uninit();
    let mut type_: JsonbIteratorToken;

    it = JsonbIteratorInit(&raw mut (*jb).root);

    /*
     * Just recursively iterating over jsonb and call callback on all
     * corresponding elements
     */
    loop {
        type_ = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), false);
        if type_ == WJB_DONE {
            break;
        }

        if type_ == WJB_KEY {
            if (flags & jtiKey) != 0 {
                action.unwrap_unchecked()(
                    state,
                    (*v.as_ptr()).val.string.val,
                    (*v.as_ptr()).val.string.len,
                );
            }

            continue;
        } else if !(type_ == WJB_VALUE || type_ == WJB_ELEM) {
            /* do not call callback for composite JsonbValue */
            continue;
        }

        /* JsonbValue is a value of object or element of array */
        match (*v.as_ptr()).type_ {
            jbvString => {
                if (flags & jtiString) != 0 {
                    action.unwrap_unchecked()(
                        state,
                        (*v.as_ptr()).val.string.val,
                        (*v.as_ptr()).val.string.len,
                    );
                }
            }
            jbvNumeric => {
                if (flags & jtiNumeric) != 0 {
                    let val: *mut c_char;

                    val = DatumGetCString(DirectFunctionCall1(
                        numeric_out,
                        NumericGetDatum((*v.as_ptr()).val.numeric),
                    ));

                    /* the size_t is converted to int by the call */
                    action.unwrap_unchecked()(state, val, strlen(val) as c_int);
                    pfree(val as *mut c_void);
                }
            }
            jbvBool => {
                if (flags & jtiBool) != 0 {
                    /* the C passes the string literals as char * */
                    if (*v.as_ptr()).val.boolean {
                        action.unwrap_unchecked()(state, c"true".as_ptr() as *mut c_char, 4);
                    } else {
                        action.unwrap_unchecked()(state, c"false".as_ptr() as *mut c_char, 5);
                    }
                }
            }
            _ => { /* do not call callback for composite JsonbValue */ }
        }
    }
}

/*
 * Iterate over json values and elements, specified by flags, and pass them
 * together with an iteration state to a specified JsonIterateStringValuesAction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn iterate_json_values(
    json: *mut text,
    flags: uint32,
    action_state: *mut c_void,
    action: JsonIterateStringValuesAction,
) {
    let mut lex = MaybeUninit::<JsonLexContext>::uninit();
    let sem: *mut JsonSemAction = palloc0_object::<JsonSemAction>();
    let state: *mut IterateJsonStringValuesState = palloc0_object::<IterateJsonStringValuesState>();

    (*state).lex = makeJsonLexContext(lex.as_mut_ptr(), json, true);
    (*state).action = action;
    (*state).action_state = action_state;
    (*state).flags = flags;

    (*sem).semstate = state as *mut c_void;
    (*sem).scalar = Some(iterate_values_scalar);
    (*sem).object_field_start = Some(iterate_values_object_field_start);

    pg_parse_json_or_ereport(lex.as_mut_ptr(), sem);
    freeJsonLexContext(lex.as_mut_ptr());
}

/*
 * An auxiliary function for iterate_json_values to invoke a specified
 * JsonIterateStringValuesAction for specified values.
 */
unsafe extern "C" fn iterate_values_scalar(
    state: *mut c_void,
    token: *mut c_char,
    tokentype: JsonTokenType,
) -> JsonParseErrorType {
    let _state: *mut IterateJsonStringValuesState = state as *mut IterateJsonStringValuesState;

    /* the size_t lengths are converted to int by the calls */
    match tokentype {
        JSON_TOKEN_STRING => {
            if ((*_state).flags & jtiString) != 0 {
                (*_state).action.unwrap_unchecked()(
                    (*_state).action_state,
                    token,
                    strlen(token) as c_int,
                );
            }
        }
        JSON_TOKEN_NUMBER => {
            if ((*_state).flags & jtiNumeric) != 0 {
                (*_state).action.unwrap_unchecked()(
                    (*_state).action_state,
                    token,
                    strlen(token) as c_int,
                );
            }
        }
        JSON_TOKEN_TRUE | JSON_TOKEN_FALSE => {
            if ((*_state).flags & jtiBool) != 0 {
                (*_state).action.unwrap_unchecked()(
                    (*_state).action_state,
                    token,
                    strlen(token) as c_int,
                );
            }
        }
        _ => { /* do not call callback for any other token */ }
    }

    JSON_SUCCESS
}

unsafe extern "C" fn iterate_values_object_field_start(
    state: *mut c_void,
    fname: *mut c_char,
    isnull: bool,
) -> JsonParseErrorType {
    let _ = isnull;
    let _state: *mut IterateJsonStringValuesState = state as *mut IterateJsonStringValuesState;

    if ((*_state).flags & jtiKey) != 0 {
        let val: *mut c_char = pstrdup(fname);

        /* the size_t is converted to int by the call */
        (*_state).action.unwrap_unchecked()((*_state).action_state, val, strlen(val) as c_int);
    }

    JSON_SUCCESS
}

/*
 * Iterate over a jsonb, and apply a specified JsonTransformStringValuesAction
 * to every string value or element. Any necessary context for a
 * JsonTransformStringValuesAction can be passed in the action_state variable.
 * Function returns a copy of an original jsonb object with transformed values.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transform_jsonb_string_values(
    jsonb: *mut Jsonb,
    action_state: *mut c_void,
    transform_action: JsonTransformStringValuesAction,
) -> *mut Jsonb {
    let mut it: *mut JsonbIterator;
    let mut v = MaybeUninit::<JsonbValue>::uninit();
    let mut type_: JsonbIteratorToken;
    let mut st: JsonbInState = zeroed();
    let mut out: *mut text;
    #[allow(unused_assignments)] /* the C's initializer, never read */ let mut is_scalar: bool =
        false;

    it = JsonbIteratorInit(&raw mut (*jsonb).root);
    is_scalar = (*it).isScalar;

    loop {
        type_ = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), false);
        if type_ == WJB_DONE {
            break;
        }

        if (type_ == WJB_VALUE || type_ == WJB_ELEM) && (*v.as_ptr()).type_ == jbvString {
            out = transform_action.unwrap_unchecked()(
                action_state,
                (*v.as_ptr()).val.string.val,
                (*v.as_ptr()).val.string.len,
            );
            /* out is probably not toasted, but let's be sure */
            out = pg_detoast_datum_packed(out);
            (*v.as_mut_ptr()).val.string.val = VARDATA_ANY(out);
            /* the Size is converted to int by the assignment */
            (*v.as_mut_ptr()).val.string.len = VARSIZE_ANY_EXHDR(out) as c_int;
            pushJsonbValue(
                &raw mut st,
                type_,
                if type_ < WJB_BEGIN_ARRAY {
                    v.as_mut_ptr()
                } else {
                    null_mut()
                },
            );
        } else {
            pushJsonbValue(
                &raw mut st,
                type_,
                if type_ == WJB_KEY || type_ == WJB_VALUE || type_ == WJB_ELEM {
                    v.as_mut_ptr()
                } else {
                    null_mut()
                },
            );
        }
    }

    if (*st.result).type_ == jbvArray {
        (*st.result).val.array.rawScalar = is_scalar;
    }

    JsonbValueToJsonb(st.result)
}

/*
 * Iterate over a json, and apply a specified JsonTransformStringValuesAction
 * to every string value or element. Any necessary context for a
 * JsonTransformStringValuesAction can be passed in the action_state variable.
 * Function returns a Text Datum, which is a copy of an original json with
 * transformed values.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transform_json_string_values(
    json: *mut text,
    action_state: *mut c_void,
    transform_action: JsonTransformStringValuesAction,
) -> *mut text {
    let mut lex = MaybeUninit::<JsonLexContext>::uninit();
    let sem: *mut JsonSemAction = palloc0_object::<JsonSemAction>();
    let state: *mut TransformJsonStringValuesState =
        palloc0_object::<TransformJsonStringValuesState>();
    let mut strbuf = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(strbuf.as_mut_ptr());

    (*state).lex = makeJsonLexContext(lex.as_mut_ptr(), json, true);
    (*state).strval = strbuf.as_mut_ptr();
    (*state).action = transform_action;
    (*state).action_state = action_state;

    (*sem).semstate = state as *mut c_void;
    (*sem).object_start = Some(transform_string_values_object_start);
    (*sem).object_end = Some(transform_string_values_object_end);
    (*sem).array_start = Some(transform_string_values_array_start);
    (*sem).array_end = Some(transform_string_values_array_end);
    (*sem).scalar = Some(transform_string_values_scalar);
    (*sem).array_element_start = Some(transform_string_values_array_element_start);
    (*sem).object_field_start = Some(transform_string_values_object_field_start);

    pg_parse_json_or_ereport(lex.as_mut_ptr(), sem);
    freeJsonLexContext(lex.as_mut_ptr());

    cstring_to_text_with_len((*(*state).strval).data, (*(*state).strval).len)
}

/*
 * Set of auxiliary functions for transform_json_string_values to invoke a
 * specified JsonTransformStringValuesAction for all values and left everything
 * else untouched.
 */
unsafe extern "C" fn transform_string_values_object_start(
    state: *mut c_void,
) -> JsonParseErrorType {
    let _state: *mut TransformJsonStringValuesState = state as *mut TransformJsonStringValuesState;

    appendStringInfoCharMacro((*_state).strval, b'{' as c_char);

    JSON_SUCCESS
}

unsafe extern "C" fn transform_string_values_object_end(state: *mut c_void) -> JsonParseErrorType {
    let _state: *mut TransformJsonStringValuesState = state as *mut TransformJsonStringValuesState;

    appendStringInfoCharMacro((*_state).strval, b'}' as c_char);

    JSON_SUCCESS
}

unsafe extern "C" fn transform_string_values_array_start(state: *mut c_void) -> JsonParseErrorType {
    let _state: *mut TransformJsonStringValuesState = state as *mut TransformJsonStringValuesState;

    appendStringInfoCharMacro((*_state).strval, b'[' as c_char);

    JSON_SUCCESS
}

unsafe extern "C" fn transform_string_values_array_end(state: *mut c_void) -> JsonParseErrorType {
    let _state: *mut TransformJsonStringValuesState = state as *mut TransformJsonStringValuesState;

    appendStringInfoCharMacro((*_state).strval, b']' as c_char);

    JSON_SUCCESS
}

unsafe extern "C" fn transform_string_values_object_field_start(
    state: *mut c_void,
    fname: *mut c_char,
    isnull: bool,
) -> JsonParseErrorType {
    let _ = isnull;
    let _state: *mut TransformJsonStringValuesState = state as *mut TransformJsonStringValuesState;

    if *(*(*_state).strval)
        .data
        .offset(((*(*_state).strval).len - 1) as isize)
        != b'{' as c_char
    {
        appendStringInfoCharMacro((*_state).strval, b',' as c_char);
    }

    /*
     * Unfortunately we don't have the quoted and escaped string any more, so
     * we have to re-escape it.
     */
    escape_json((*_state).strval, fname);
    appendStringInfoCharMacro((*_state).strval, b':' as c_char);

    JSON_SUCCESS
}

unsafe extern "C" fn transform_string_values_array_element_start(
    state: *mut c_void,
    isnull: bool,
) -> JsonParseErrorType {
    let _ = isnull;
    let _state: *mut TransformJsonStringValuesState = state as *mut TransformJsonStringValuesState;

    if *(*(*_state).strval)
        .data
        .offset(((*(*_state).strval).len - 1) as isize)
        != b'[' as c_char
    {
        appendStringInfoCharMacro((*_state).strval, b',' as c_char);
    }

    JSON_SUCCESS
}

unsafe extern "C" fn transform_string_values_scalar(
    state: *mut c_void,
    token: *mut c_char,
    tokentype: JsonTokenType,
) -> JsonParseErrorType {
    let _state: *mut TransformJsonStringValuesState = state as *mut TransformJsonStringValuesState;

    if tokentype == JSON_TOKEN_STRING {
        /* the size_t is converted to int by the call */
        let out: *mut text = (*_state).action.unwrap_unchecked()(
            (*_state).action_state,
            token,
            strlen(token) as c_int,
        );

        escape_json_text((*_state).strval, out);
    } else {
        appendStringInfoString((*_state).strval, token);
    }

    JSON_SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_get_first_token(json: *mut text, throw_error: bool) -> JsonTokenType {
    let mut lex = MaybeUninit::<JsonLexContext>::uninit();
    let result: JsonParseErrorType;

    makeJsonLexContext(lex.as_mut_ptr(), json, false);

    /* Lex exactly one token from the input and check its type. */
    result = json_lex(lex.as_mut_ptr());

    if result == JSON_SUCCESS {
        return (*lex.as_ptr()).token_type;
    }

    if throw_error {
        json_errsave_error(result, lex.as_mut_ptr(), null_mut());
    }

    JSON_TOKEN_INVALID /* invalid json */
}

/*
 * Determine how we want to print values of a given type in datum_to_json(b).
 *
 * Given the datatype OID, return its JsonTypeCategory, as well as the type's
 * output function OID.  If the returned category is JSONTYPE_CAST, we return
 * the OID of the type->JSON cast function instead.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_categorize_type(
    mut typoid: Oid,
    is_jsonb: bool,
    tcategory: *mut JsonTypeCategory,
    outfuncoid: *mut Oid,
) {
    /* set by getTypeOutputInfo() */
    let mut typisvarlena: bool = false;

    /* Look through any domain */
    typoid = getBaseType(typoid);

    *outfuncoid = InvalidOid;

    match typoid {
        t if t == BOOLOID as Oid => {
            *outfuncoid = F_BOOLOUT as Oid;
            *tcategory = JSONTYPE_BOOL;
        }

        t if t == INT2OID as Oid
            || t == INT4OID as Oid
            || t == INT8OID as Oid
            || t == FLOAT4OID as Oid
            || t == FLOAT8OID as Oid
            || t == NUMERICOID as Oid =>
        {
            getTypeOutputInfo(typoid, outfuncoid, &raw mut typisvarlena);
            *tcategory = JSONTYPE_NUMERIC;
        }

        t if t == DATEOID as Oid => {
            *outfuncoid = F_DATE_OUT as Oid;
            *tcategory = JSONTYPE_DATE;
        }

        t if t == TIMESTAMPOID as Oid => {
            *outfuncoid = F_TIMESTAMP_OUT as Oid;
            *tcategory = JSONTYPE_TIMESTAMP;
        }

        t if t == TIMESTAMPTZOID as Oid => {
            *outfuncoid = F_TIMESTAMPTZ_OUT as Oid;
            *tcategory = JSONTYPE_TIMESTAMPTZ;
        }

        t if t == JSONOID as Oid => {
            getTypeOutputInfo(typoid, outfuncoid, &raw mut typisvarlena);
            *tcategory = JSONTYPE_JSON;
        }

        t if t == JSONBOID as Oid => {
            getTypeOutputInfo(typoid, outfuncoid, &raw mut typisvarlena);
            *tcategory = if is_jsonb {
                JSONTYPE_JSONB
            } else {
                JSONTYPE_JSON
            };
        }

        _ => {
            /* Check for arrays and composites */
            if OidIsValid(get_element_type(typoid))
                || typoid == ANYARRAYOID as Oid
                || typoid == ANYCOMPATIBLEARRAYOID as Oid
                || typoid == RECORDARRAYOID as Oid
            {
                *outfuncoid = F_ARRAY_OUT as Oid;
                *tcategory = JSONTYPE_ARRAY;
            } else if type_is_rowtype(typoid) {
                /* includes RECORDOID */
                *outfuncoid = F_RECORD_OUT as Oid;
                *tcategory = JSONTYPE_COMPOSITE;
            } else {
                /*
                 * It's probably the general case.  But let's look for a cast
                 * to json (note: not to jsonb even if is_jsonb is true), if
                 * it's not built-in.
                 */
                *tcategory = JSONTYPE_OTHER;
                /* Oid >= int: the int is converted to Oid */
                if typoid >= FirstNormalObjectId as Oid {
                    /* set by find_coercion_pathway() */
                    let mut castfunc: Oid = InvalidOid;
                    let ctype: CoercionPathType;

                    ctype = find_coercion_pathway(
                        JSONOID as Oid,
                        typoid,
                        COERCION_EXPLICIT,
                        &raw mut castfunc,
                    );
                    if ctype == COERCION_PATH_FUNC && OidIsValid(castfunc) {
                        *outfuncoid = castfunc;
                        *tcategory = JSONTYPE_CAST;
                    } else {
                        /* non builtin type with no cast */
                        getTypeOutputInfo(typoid, outfuncoid, &raw mut typisvarlena);
                    }
                } else {
                    /* any other builtin type */
                    getTypeOutputInfo(typoid, outfuncoid, &raw mut typisvarlena);
                }
            }
        }
    }
}
