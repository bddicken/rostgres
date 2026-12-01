/*-------------------------------------------------------------------------
 *
 * wparser.rs
 *		Standard interface to word parser
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/tsearch/wparser.rs
 *
 * Ported from wparser.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(ts_token_type_byid(_));
pg_check_decl!(ts_token_type_byname(_));
pg_check_decl!(ts_parse_byid(_));
pg_check_decl!(ts_parse_byname(_));
pg_check_decl!(ts_headline_byid_opt(_));
pg_check_decl!(ts_headline_byid(_));
pg_check_decl!(ts_headline(_));
pg_check_decl!(ts_headline_opt(_));
pg_check_decl!(ts_headline_jsonb_byid_opt(_));
pg_check_decl!(ts_headline_jsonb(_));
pg_check_decl!(ts_headline_jsonb_byid(_));
pg_check_decl!(ts_headline_jsonb_opt(_));
pg_check_decl!(ts_headline_json_byid_opt(_));
pg_check_decl!(ts_headline_json(_));
pg_check_decl!(ts_headline_json_byid(_));
pg_check_decl!(ts_headline_json_opt(_));

/******sql-level interface******/

#[repr(C)]
struct TSTokenTypeStorage {
    cur: c_int,
    list: *mut LexDescr,
}

/* state for ts_headline_json_* */
#[repr(C)]
struct HeadlineJsonState {
    prs: *mut HeadlineParsedText,
    cfg: *mut TSConfigCacheEntry,
    prsobj: *mut TSParserCacheEntry,
    query: TSQuery,
    prsoptions: *mut List,
    transformed: bool,
}

unsafe fn tt_setup_firstcall(funcctx: *mut FuncCallContext, fcinfo: FunctionCallInfo, prsid: Oid) {
    pg_func!(tt_setup_firstcall);
    /* filled in by get_call_result_type() */
    let mut tupdesc: TupleDesc = null_mut();
    let oldcontext: MemoryContext;
    let st: *mut TSTokenTypeStorage;
    let prs: *mut TSParserCacheEntry = lookup_ts_parser_cache(prsid);

    if !OidIsValid((*prs).lextypeOid) {
        elog!(
            ERROR,
            "method lextype isn't defined for text search parser %u",
            prsid
        );
    }

    oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

    st = palloc_object::<TSTokenTypeStorage>();
    (*st).cur = 0;
    /* lextype takes one dummy argument */
    (*st).list = DatumGetPointer(OidFunctionCall1((*prs).lextypeOid, 0 as Datum)) as *mut LexDescr;
    (*funcctx).user_fctx = st as *mut c_void;

    if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
        elog!(ERROR, "return type must be a row type");
    }
    (*funcctx).tuple_desc = tupdesc;
    (*funcctx).attinmeta = TupleDescGetAttInMetadata(tupdesc);

    MemoryContextSwitchTo(oldcontext);
}

unsafe fn tt_process_call(funcctx: *mut FuncCallContext) -> Datum {
    let st: *mut TSTokenTypeStorage;

    st = (*funcctx).user_fctx as *mut TSTokenTypeStorage;
    if !(*st).list.is_null() && (*(*st).list.offset((*st).cur as isize)).lexid != 0 {
        let result: Datum;
        let mut values: [*mut c_char; 3] = [null_mut(); 3];
        /* uninitialized in the C; filled in by sprintf() */
        let mut txtid: [c_char; 16] = [0; 16];
        let tuple: HeapTuple;

        sprintf!(
            (&raw mut txtid).cast::<c_char>(),
            "%d",
            (*(*st).list.offset((*st).cur as isize)).lexid
        );
        values[0] = (&raw mut txtid).cast::<c_char>();
        values[1] = (*(*st).list.offset((*st).cur as isize)).alias;
        values[2] = (*(*st).list.offset((*st).cur as isize)).descr;

        tuple = BuildTupleFromCStrings(
            (*funcctx).attinmeta,
            (&raw mut values).cast::<*mut c_char>(),
        );
        result = HeapTupleGetDatum(tuple);

        pfree(values[1] as *mut c_void);
        pfree(values[2] as *mut c_void);
        (*st).cur += 1;
        return result;
    }
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_token_type_byid(fcinfo: FunctionCallInfo) -> Datum {
    let mut funcctx: *mut FuncCallContext;
    let result: Datum;

    if SRF_IS_FIRSTCALL(fcinfo) {
        funcctx = SRF_FIRSTCALL_INIT(fcinfo);
        tt_setup_firstcall(funcctx, fcinfo, PG_GETARG_OID(fcinfo, 0));
    }

    funcctx = SRF_PERCALL_SETUP(fcinfo);

    /* if ((result = tt_process_call(funcctx)) != (Datum) 0) */
    result = tt_process_call(funcctx);
    if result != 0 as Datum {
        SRF_RETURN_NEXT!(fcinfo, funcctx, result);
    }
    SRF_RETURN_DONE!(fcinfo, funcctx);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_token_type_byname(fcinfo: FunctionCallInfo) -> Datum {
    let mut funcctx: *mut FuncCallContext;
    let result: Datum;

    if SRF_IS_FIRSTCALL(fcinfo) {
        let prsname: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
        let prsId: Oid;

        funcctx = SRF_FIRSTCALL_INIT(fcinfo);
        prsId = get_ts_parser_oid(textToQualifiedNameList(prsname), false);
        tt_setup_firstcall(funcctx, fcinfo, prsId);
    }

    funcctx = SRF_PERCALL_SETUP(fcinfo);

    /* if ((result = tt_process_call(funcctx)) != (Datum) 0) */
    result = tt_process_call(funcctx);
    if result != 0 as Datum {
        SRF_RETURN_NEXT!(fcinfo, funcctx, result);
    }
    SRF_RETURN_DONE!(fcinfo, funcctx);
}

#[repr(C)]
struct LexemeEntry {
    type_: c_int,
    lexeme: *mut c_char,
}

#[repr(C)]
struct PrsStorage {
    cur: c_int,
    len: c_int,
    list: *mut LexemeEntry,
}

unsafe fn prs_setup_firstcall(
    funcctx: *mut FuncCallContext,
    fcinfo: FunctionCallInfo,
    prsid: Oid,
    txt: *mut text,
) {
    pg_func!(prs_setup_firstcall);
    /* filled in by get_call_result_type() */
    let mut tupdesc: TupleDesc = null_mut();
    let oldcontext: MemoryContext;
    let st: *mut PrsStorage;
    let prs: *mut TSParserCacheEntry = lookup_ts_parser_cache(prsid);
    let mut lex: *mut c_char = null_mut();
    let mut llen: c_int = 0;
    let mut type_: c_int;
    let prsdata: *mut c_void;

    oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

    st = palloc_object::<PrsStorage>();
    (*st).cur = 0;
    (*st).len = 16;
    /* the int is converted to Size by palloc_array() */
    (*st).list = palloc_array::<LexemeEntry>((*st).len as Size);

    /* the Size length is converted to int32 by Int32GetDatum() */
    prsdata = DatumGetPointer(FunctionCall2(
        &raw mut (*prs).prsstart,
        PointerGetDatum(VARDATA_ANY(txt)),
        Int32GetDatum(VARSIZE_ANY_EXHDR(txt) as int32),
    ));

    loop {
        type_ = DatumGetInt32(FunctionCall3(
            &raw mut (*prs).prstoken,
            PointerGetDatum(prsdata),
            PointerGetDatum(&raw mut lex),
            PointerGetDatum(&raw mut llen),
        ));
        if type_ == 0 {
            break;
        }

        if (*st).cur >= (*st).len {
            (*st).len = 2i32.wrapping_mul((*st).len);
            /* sizeof * int: the int is converted to size_t */
            (*st).list = repalloc(
                (*st).list as *mut c_void,
                size_of::<LexemeEntry>().wrapping_mul((*st).len as usize),
            ) as *mut LexemeEntry;
        }
        /* llen + 1 is an int, converted to Size by palloc() */
        (*(*st).list.offset((*st).cur as isize)).lexeme =
            palloc(llen.wrapping_add(1) as Size) as *mut c_char;
        /* llen is converted to size_t */
        memcpy(
            (*(*st).list.offset((*st).cur as isize)).lexeme as *mut c_void,
            lex as *const c_void,
            llen as usize,
        );
        *(*(*st).list.offset((*st).cur as isize))
            .lexeme
            .offset(llen as isize) = b'\0' as c_char;
        (*(*st).list.offset((*st).cur as isize)).type_ = type_;
        (*st).cur += 1;
    }

    FunctionCall1(&raw mut (*prs).prsend, PointerGetDatum(prsdata));

    (*st).len = (*st).cur;
    (*st).cur = 0;

    (*funcctx).user_fctx = st as *mut c_void;
    if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
        elog!(ERROR, "return type must be a row type");
    }
    (*funcctx).tuple_desc = tupdesc;
    (*funcctx).attinmeta = TupleDescGetAttInMetadata(tupdesc);
    MemoryContextSwitchTo(oldcontext);
}

unsafe fn prs_process_call(funcctx: *mut FuncCallContext) -> Datum {
    let st: *mut PrsStorage;

    st = (*funcctx).user_fctx as *mut PrsStorage;
    if (*st).cur < (*st).len {
        let result: Datum;
        let mut values: [*mut c_char; 2] = [null_mut(); 2];
        /* uninitialized in the C; filled in by sprintf() */
        let mut tid: [c_char; 16] = [0; 16];
        let tuple: HeapTuple;

        values[0] = (&raw mut tid).cast::<c_char>();
        sprintf!(
            (&raw mut tid).cast::<c_char>(),
            "%d",
            (*(*st).list.offset((*st).cur as isize)).type_
        );
        values[1] = (*(*st).list.offset((*st).cur as isize)).lexeme;
        tuple = BuildTupleFromCStrings(
            (*funcctx).attinmeta,
            (&raw mut values).cast::<*mut c_char>(),
        );
        result = HeapTupleGetDatum(tuple);

        pfree(values[1] as *mut c_void);
        (*st).cur += 1;
        return result;
    }
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_parse_byid(fcinfo: FunctionCallInfo) -> Datum {
    let mut funcctx: *mut FuncCallContext;
    let result: Datum;

    if SRF_IS_FIRSTCALL(fcinfo) {
        let txt: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);

        funcctx = SRF_FIRSTCALL_INIT(fcinfo);
        prs_setup_firstcall(funcctx, fcinfo, PG_GETARG_OID(fcinfo, 0), txt);
        PG_FREE_IF_COPY(fcinfo, txt, 1);
    }

    funcctx = SRF_PERCALL_SETUP(fcinfo);

    /* if ((result = prs_process_call(funcctx)) != (Datum) 0) */
    result = prs_process_call(funcctx);
    if result != 0 as Datum {
        SRF_RETURN_NEXT!(fcinfo, funcctx, result);
    }
    SRF_RETURN_DONE!(fcinfo, funcctx);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_parse_byname(fcinfo: FunctionCallInfo) -> Datum {
    let mut funcctx: *mut FuncCallContext;
    let result: Datum;

    if SRF_IS_FIRSTCALL(fcinfo) {
        let prsname: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
        let txt: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
        let prsId: Oid;

        funcctx = SRF_FIRSTCALL_INIT(fcinfo);
        prsId = get_ts_parser_oid(textToQualifiedNameList(prsname), false);
        prs_setup_firstcall(funcctx, fcinfo, prsId, txt);
    }

    funcctx = SRF_PERCALL_SETUP(fcinfo);

    /* if ((result = prs_process_call(funcctx)) != (Datum) 0) */
    result = prs_process_call(funcctx);
    if result != 0 as Datum {
        SRF_RETURN_NEXT!(fcinfo, funcctx, result);
    }
    SRF_RETURN_DONE!(fcinfo, funcctx);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_headline_byid_opt(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(ts_headline_byid_opt);
    let tsconfig: Oid = PG_GETARG_OID(fcinfo, 0);
    let in_: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let query: TSQuery = PG_GETARG_TSQUERY(fcinfo, 2);
    let opt: *mut text = if PG_NARGS(fcinfo) > 3 && !PG_GETARG_POINTER(fcinfo, 3).is_null() {
        PG_GETARG_TEXT_PP(fcinfo, 3)
    } else {
        null_mut()
    };
    /* uninitialized in the C; cleared by the memset() below */
    let mut prs: HeadlineParsedText = core::mem::zeroed();
    let prsoptions: *mut List;
    let out: *mut text;
    let cfg: *mut TSConfigCacheEntry;
    let prsobj: *mut TSParserCacheEntry;

    cfg = lookup_ts_config_cache(tsconfig);
    prsobj = lookup_ts_parser_cache((*cfg).prsId);

    if !OidIsValid((*prsobj).headlineOid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("text search parser does not support headline creation")
        );
    }

    memset(
        (&raw mut prs) as *mut c_void,
        0,
        size_of::<HeadlineParsedText>(),
    );
    prs.lenwords = 32;
    /* the int32 is converted to Size by palloc_array() */
    prs.words = palloc_array::<HeadlineWordEntry>(prs.lenwords as Size);

    /* the Size length is converted to the int32 parameter */
    hlparsetext(
        (*cfg).cfgId,
        &raw mut prs,
        query,
        VARDATA_ANY(in_),
        VARSIZE_ANY_EXHDR(in_) as int32,
    );

    if !opt.is_null() {
        prsoptions = deserialize_deflist(PointerGetDatum(opt));
    } else {
        prsoptions = null_mut(); /* NIL */
    }

    FunctionCall3(
        &raw mut (*prsobj).prsheadline,
        PointerGetDatum(&raw mut prs),
        PointerGetDatum(prsoptions),
        PointerGetDatum(query),
    );

    out = generateHeadline(&raw mut prs);

    PG_FREE_IF_COPY(fcinfo, in_, 1);
    PG_FREE_IF_COPY(fcinfo, query, 2);
    if !opt.is_null() {
        PG_FREE_IF_COPY(fcinfo, opt, 3);
    }
    pfree(prs.words as *mut c_void);
    pfree(prs.startsel as *mut c_void);
    pfree(prs.stopsel as *mut c_void);

    PointerGetDatum(out)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_headline_byid(fcinfo: FunctionCallInfo) -> Datum {
    DirectFunctionCall3(
        ts_headline_byid_opt,
        PG_GETARG_DATUM(fcinfo, 0),
        PG_GETARG_DATUM(fcinfo, 1),
        PG_GETARG_DATUM(fcinfo, 2),
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_headline(fcinfo: FunctionCallInfo) -> Datum {
    DirectFunctionCall3(
        ts_headline_byid_opt,
        ObjectIdGetDatum(getTSCurrentConfig(true)),
        PG_GETARG_DATUM(fcinfo, 0),
        PG_GETARG_DATUM(fcinfo, 1),
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_headline_opt(fcinfo: FunctionCallInfo) -> Datum {
    DirectFunctionCall4(
        ts_headline_byid_opt,
        ObjectIdGetDatum(getTSCurrentConfig(true)),
        PG_GETARG_DATUM(fcinfo, 0),
        PG_GETARG_DATUM(fcinfo, 1),
        PG_GETARG_DATUM(fcinfo, 2),
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_headline_jsonb_byid_opt(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(ts_headline_jsonb_byid_opt);
    let tsconfig: Oid = PG_GETARG_OID(fcinfo, 0);
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 1);
    let query: TSQuery = PG_GETARG_TSQUERY(fcinfo, 2);
    let opt: *mut text = if PG_NARGS(fcinfo) > 3 && !PG_GETARG_POINTER(fcinfo, 3).is_null() {
        PG_GETARG_TEXT_P(fcinfo, 3)
    } else {
        null_mut()
    };
    let out: *mut Jsonb;
    let action: JsonTransformStringValuesAction = Some(headline_json_value);
    /* uninitialized in the C; cleared by the memset() below */
    let mut prs: HeadlineParsedText = core::mem::zeroed();
    let state: *mut HeadlineJsonState = palloc0_object::<HeadlineJsonState>();

    memset(
        (&raw mut prs) as *mut c_void,
        0,
        size_of::<HeadlineParsedText>(),
    );
    prs.lenwords = 32;
    /* the int32 is converted to Size by palloc_array() */
    prs.words = palloc_array::<HeadlineWordEntry>(prs.lenwords as Size);

    (*state).prs = &raw mut prs;
    (*state).cfg = lookup_ts_config_cache(tsconfig);
    (*state).prsobj = lookup_ts_parser_cache((*(*state).cfg).prsId);
    (*state).query = query;
    if !opt.is_null() {
        (*state).prsoptions = deserialize_deflist(PointerGetDatum(opt));
    } else {
        (*state).prsoptions = null_mut(); /* NIL */
    }

    if !OidIsValid((*(*state).prsobj).headlineOid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("text search parser does not support headline creation")
        );
    }

    out = transform_jsonb_string_values(jb, state as *mut c_void, action);

    PG_FREE_IF_COPY(fcinfo, jb, 1);
    PG_FREE_IF_COPY(fcinfo, query, 2);
    if !opt.is_null() {
        PG_FREE_IF_COPY(fcinfo, opt, 3);
    }

    pfree(prs.words as *mut c_void);

    if (*state).transformed {
        pfree(prs.startsel as *mut c_void);
        pfree(prs.stopsel as *mut c_void);
    }

    JsonbPGetDatum(out)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_headline_jsonb(fcinfo: FunctionCallInfo) -> Datum {
    DirectFunctionCall3(
        ts_headline_jsonb_byid_opt,
        ObjectIdGetDatum(getTSCurrentConfig(true)),
        PG_GETARG_DATUM(fcinfo, 0),
        PG_GETARG_DATUM(fcinfo, 1),
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_headline_jsonb_byid(fcinfo: FunctionCallInfo) -> Datum {
    DirectFunctionCall3(
        ts_headline_jsonb_byid_opt,
        PG_GETARG_DATUM(fcinfo, 0),
        PG_GETARG_DATUM(fcinfo, 1),
        PG_GETARG_DATUM(fcinfo, 2),
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_headline_jsonb_opt(fcinfo: FunctionCallInfo) -> Datum {
    DirectFunctionCall4(
        ts_headline_jsonb_byid_opt,
        ObjectIdGetDatum(getTSCurrentConfig(true)),
        PG_GETARG_DATUM(fcinfo, 0),
        PG_GETARG_DATUM(fcinfo, 1),
        PG_GETARG_DATUM(fcinfo, 2),
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_headline_json_byid_opt(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(ts_headline_json_byid_opt);
    let tsconfig: Oid = PG_GETARG_OID(fcinfo, 0);
    let json: *mut text = PG_GETARG_TEXT_P(fcinfo, 1);
    let query: TSQuery = PG_GETARG_TSQUERY(fcinfo, 2);
    let opt: *mut text = if PG_NARGS(fcinfo) > 3 && !PG_GETARG_POINTER(fcinfo, 3).is_null() {
        PG_GETARG_TEXT_P(fcinfo, 3)
    } else {
        null_mut()
    };
    let out: *mut text;
    let action: JsonTransformStringValuesAction = Some(headline_json_value);

    /* uninitialized in the C; cleared by the memset() below */
    let mut prs: HeadlineParsedText = core::mem::zeroed();
    let state: *mut HeadlineJsonState = palloc0_object::<HeadlineJsonState>();

    memset(
        (&raw mut prs) as *mut c_void,
        0,
        size_of::<HeadlineParsedText>(),
    );
    prs.lenwords = 32;
    /* the int32 is converted to Size by palloc_array() */
    prs.words = palloc_array::<HeadlineWordEntry>(prs.lenwords as Size);

    (*state).prs = &raw mut prs;
    (*state).cfg = lookup_ts_config_cache(tsconfig);
    (*state).prsobj = lookup_ts_parser_cache((*(*state).cfg).prsId);
    (*state).query = query;
    if !opt.is_null() {
        (*state).prsoptions = deserialize_deflist(PointerGetDatum(opt));
    } else {
        (*state).prsoptions = null_mut(); /* NIL */
    }

    if !OidIsValid((*(*state).prsobj).headlineOid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("text search parser does not support headline creation")
        );
    }

    out = transform_json_string_values(json, state as *mut c_void, action);

    PG_FREE_IF_COPY(fcinfo, json, 1);
    PG_FREE_IF_COPY(fcinfo, query, 2);
    if !opt.is_null() {
        PG_FREE_IF_COPY(fcinfo, opt, 3);
    }
    pfree(prs.words as *mut c_void);

    if (*state).transformed {
        pfree(prs.startsel as *mut c_void);
        pfree(prs.stopsel as *mut c_void);
    }

    PointerGetDatum(out)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_headline_json(fcinfo: FunctionCallInfo) -> Datum {
    DirectFunctionCall3(
        ts_headline_json_byid_opt,
        ObjectIdGetDatum(getTSCurrentConfig(true)),
        PG_GETARG_DATUM(fcinfo, 0),
        PG_GETARG_DATUM(fcinfo, 1),
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_headline_json_byid(fcinfo: FunctionCallInfo) -> Datum {
    DirectFunctionCall3(
        ts_headline_json_byid_opt,
        PG_GETARG_DATUM(fcinfo, 0),
        PG_GETARG_DATUM(fcinfo, 1),
        PG_GETARG_DATUM(fcinfo, 2),
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_headline_json_opt(fcinfo: FunctionCallInfo) -> Datum {
    DirectFunctionCall4(
        ts_headline_json_byid_opt,
        ObjectIdGetDatum(getTSCurrentConfig(true)),
        PG_GETARG_DATUM(fcinfo, 0),
        PG_GETARG_DATUM(fcinfo, 1),
        PG_GETARG_DATUM(fcinfo, 2),
    )
}

/*
 * Return headline in text from, generated from a json(b) element
 *
 * Static in the C, but passed to transform_json(b)_string_values() as a C
 * function pointer, so it has the C ABI.
 */
unsafe extern "C" fn headline_json_value(
    _state: *mut c_void,
    elem_value: *mut c_char,
    elem_len: c_int,
) -> *mut text {
    let state: *mut HeadlineJsonState = _state as *mut HeadlineJsonState;

    let prs: *mut HeadlineParsedText = (*state).prs;
    let cfg: *mut TSConfigCacheEntry = (*state).cfg;
    let prsobj: *mut TSParserCacheEntry = (*state).prsobj;
    let query: TSQuery = (*state).query;
    let prsoptions: *mut List = (*state).prsoptions;

    (*prs).curwords = 0;
    hlparsetext((*cfg).cfgId, prs, query, elem_value, elem_len);
    FunctionCall3(
        &raw mut (*prsobj).prsheadline,
        PointerGetDatum(prs),
        PointerGetDatum(prsoptions),
        PointerGetDatum(query),
    );

    (*state).transformed = true;
    generateHeadline(prs)
}
