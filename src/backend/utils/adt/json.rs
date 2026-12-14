/*-------------------------------------------------------------------------
 *
 * json.rs
 *		JSON data type support.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/json.rs
 *
 * Ported from json.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_uint, c_void};
use core::mem::{MaybeUninit, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset, strlen, strncmp};
use pg_sys::*;

pg_check_decl!(json_in(_));
pg_check_decl!(json_out(_));
pg_check_decl!(json_send(_));
pg_check_decl!(json_recv(_));
pg_check_decl!(JsonEncodeDateTime(_, _, _, _));
pg_check_decl!(composite_to_json(_, _, _));
pg_check_decl!(array_to_json(_));
pg_check_decl!(array_to_json_pretty(_));
pg_check_decl!(row_to_json(_));
pg_check_decl!(row_to_json_pretty(_));
pg_check_decl!(to_json_is_immutable(_));
pg_check_decl!(to_json(_));
pg_check_decl!(datum_to_json(_, _, _));
pg_check_decl!(json_agg_transfn(_));
pg_check_decl!(json_agg_strict_transfn(_));
pg_check_decl!(json_agg_finalfn(_));
pg_check_decl!(json_object_agg_transfn(_));
pg_check_decl!(json_object_agg_strict_transfn(_));
pg_check_decl!(json_object_agg_unique_transfn(_));
pg_check_decl!(json_object_agg_unique_strict_transfn(_));
pg_check_decl!(json_object_agg_finalfn(_));
pg_check_decl!(json_build_object_worker(_, _, _, _, _, _));
pg_check_decl!(json_build_object(_));
pg_check_decl!(json_build_object_noargs(_));
pg_check_decl!(json_build_array_worker(_, _, _, _, _));
pg_check_decl!(json_build_array(_));
pg_check_decl!(json_build_array_noargs(_));
pg_check_decl!(json_object(_));
pg_check_decl!(json_object_two_arg(_));
pg_check_decl!(escape_json(_, _));
pg_check_decl!(escape_json_with_len(_, _, _));
pg_check_decl!(escape_json_text(_, _));
pg_check_decl!(json_validate(_, _, _));
pg_check_decl!(json_typeof(_));

/*
 * Support for fast key uniqueness checking.
 *
 * We maintain a hash table of used keys in JSON objects for fast detection
 * of duplicates.
 */
/* Common context for key uniqueness check */
type JsonUniqueCheckState = *mut HTAB; /* hash table for key names */

/* Hash entry for JsonUniqueCheckState */
#[repr(C)]
struct JsonUniqueHashEntry {
    key: *const c_char,
    key_len: c_int,
    object_id: c_int,
}

/* Stack element for key uniqueness check during JSON parsing */
#[repr(C)]
struct JsonUniqueStackEntry {
    parent: *mut JsonUniqueStackEntry,
    object_id: c_int,
}

/* Context struct for key uniqueness check during JSON parsing */
#[repr(C)]
struct JsonUniqueParsingState {
    lex: *mut JsonLexContext,
    check: JsonUniqueCheckState,
    stack: *mut JsonUniqueStackEntry,
    id_counter: c_int,
    unique: bool,
}

/* Context struct for key uniqueness check during JSON building */
#[repr(C)]
struct JsonUniqueBuilderState {
    check: JsonUniqueCheckState,  /* unique check */
    skipped_keys: StringInfoData, /* skipped keys with NULL values */
    mcxt: MemoryContext,          /* context for saving skipped keys */
}

/* State struct for JSON aggregation */
#[repr(C)]
struct JsonAggState {
    str: StringInfo,
    key_category: JsonTypeCategory,
    key_output_func: Oid,
    val_category: JsonTypeCategory,
    val_output_func: Oid,
    unique_check: JsonUniqueBuilderState,
}

/*
 * Input.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_in(fcinfo: FunctionCallInfo) -> Datum {
    let json: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let result: *mut text = cstring_to_text(json);
    let mut lex = MaybeUninit::<JsonLexContext>::uninit();

    /* validate it */
    makeJsonLexContext(lex.as_mut_ptr(), result, false);
    if !pg_parse_json_or_errsave(
        lex.as_mut_ptr(),
        &raw const nullSemAction,
        (*fcinfo).context,
    ) {
        PG_RETURN_NULL!(fcinfo);
    }

    /* Internal representation is the same as text */
    PointerGetDatum(result)
}

/*
 * Output.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_out(fcinfo: FunctionCallInfo) -> Datum {
    /* we needn't detoast because text_to_cstring will handle that */
    let txt: Datum = PG_GETARG_DATUM(fcinfo, 0);

    CStringGetDatum(TextDatumGetCString(txt))
}

/*
 * Binary send.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_send(fcinfo: FunctionCallInfo) -> Datum {
    let t: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendtext(
        buf.as_mut_ptr(),
        VARDATA_ANY(t),
        VARSIZE_ANY_EXHDR(t) as c_int,
    );
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*
 * Binary receive.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_recv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let str: *mut c_char;
    let mut nbytes: c_int = 0;
    let mut lex = MaybeUninit::<JsonLexContext>::uninit();

    str = pq_getmsgtext(buf, (*buf).len.wrapping_sub((*buf).cursor), &raw mut nbytes);

    /* Validate it. */
    /* nbytes (int) is converted to the size_t parameter */
    makeJsonLexContextCstringLen(
        lex.as_mut_ptr(),
        str,
        nbytes as usize,
        GetDatabaseEncoding(),
        false,
    );
    pg_parse_json_or_ereport(lex.as_mut_ptr(), &raw const nullSemAction);

    PointerGetDatum(cstring_to_text_with_len(str, nbytes))
}

/*
 * Turn a Datum into JSON text, appending the string to "result".
 *
 * tcategory and outfuncoid are from a previous call to json_categorize_type,
 * except that if is_null is true then they can be invalid.
 *
 * If key_scalar is true, the value is being printed as a key, so insist
 * it's of an acceptable type, and force it to be quoted.
 */
unsafe fn datum_to_json_internal(
    val: Datum,
    is_null: bool,
    result: StringInfo,
    tcategory: JsonTypeCategory,
    outfuncoid: Oid,
    key_scalar: bool,
) {
    pg_func!(datum_to_json_internal);
    let outputstr: *mut c_char;
    let jsontext: *mut text;
    let aclresult: AclResult;

    check_stack_depth();

    /* callers are expected to ensure that null keys are not passed in */
    Assert!(!(key_scalar && is_null));

    if is_null {
        appendBinaryStringInfo(
            result,
            c"null".as_ptr() as *const c_void,
            strlen(c"null".as_ptr()) as c_int,
        );
        return;
    }

    if key_scalar
        && (tcategory == JSONTYPE_ARRAY
            || tcategory == JSONTYPE_COMPOSITE
            || tcategory == JSONTYPE_JSON
            || tcategory == JSONTYPE_CAST)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("key value must be scalar, not array, composite, or json")
        );
    }

    match tcategory {
        JSONTYPE_ARRAY => {
            array_to_json_internal(val, result, false);
        }
        JSONTYPE_COMPOSITE => {
            composite_to_json(val, result, false);
        }
        JSONTYPE_BOOL => {
            if key_scalar {
                appendStringInfoChar(result, b'"' as c_char);
            }
            if DatumGetBool(val) {
                appendBinaryStringInfo(
                    result,
                    c"true".as_ptr() as *const c_void,
                    strlen(c"true".as_ptr()) as c_int,
                );
            } else {
                appendBinaryStringInfo(
                    result,
                    c"false".as_ptr() as *const c_void,
                    strlen(c"false".as_ptr()) as c_int,
                );
            }
            if key_scalar {
                appendStringInfoChar(result, b'"' as c_char);
            }
        }
        JSONTYPE_NUMERIC => {
            outputstr = OidOutputFunctionCall(outfuncoid, val);

            /*
             * Don't quote a non-key if it's a valid JSON number (i.e., not
             * "Infinity", "-Infinity", or "NaN").  Since we know this is a
             * numeric data type's output, we simplify and open-code the
             * validation for better performance.
             */
            if !key_scalar
                && ((*outputstr >= b'0' as c_char && *outputstr <= b'9' as c_char)
                    || (*outputstr == b'-' as c_char
                        && (*outputstr.add(1) >= b'0' as c_char
                            && *outputstr.add(1) <= b'9' as c_char)))
            {
                appendStringInfoString(result, outputstr);
            } else {
                appendStringInfoChar(result, b'"' as c_char);
                appendStringInfoString(result, outputstr);
                appendStringInfoChar(result, b'"' as c_char);
            }
            pfree(outputstr as *mut c_void);
        }
        JSONTYPE_DATE => {
            /* uninitialized in the C */
            let mut buf: [c_char; (MAXDATELEN + 1) as usize] = [0; (MAXDATELEN + 1) as usize];

            JsonEncodeDateTime(buf.as_mut_ptr(), val, DATEOID as Oid, null_mut());
            appendStringInfoChar(result, b'"' as c_char);
            appendStringInfoString(result, buf.as_ptr());
            appendStringInfoChar(result, b'"' as c_char);
        }
        JSONTYPE_TIMESTAMP => {
            /* uninitialized in the C */
            let mut buf: [c_char; (MAXDATELEN + 1) as usize] = [0; (MAXDATELEN + 1) as usize];

            JsonEncodeDateTime(buf.as_mut_ptr(), val, TIMESTAMPOID as Oid, null_mut());
            appendStringInfoChar(result, b'"' as c_char);
            appendStringInfoString(result, buf.as_ptr());
            appendStringInfoChar(result, b'"' as c_char);
        }
        JSONTYPE_TIMESTAMPTZ => {
            /* uninitialized in the C */
            let mut buf: [c_char; (MAXDATELEN + 1) as usize] = [0; (MAXDATELEN + 1) as usize];

            JsonEncodeDateTime(buf.as_mut_ptr(), val, TIMESTAMPTZOID as Oid, null_mut());
            appendStringInfoChar(result, b'"' as c_char);
            appendStringInfoString(result, buf.as_ptr());
            appendStringInfoChar(result, b'"' as c_char);
        }
        JSONTYPE_JSON => {
            /* JSON and JSONB output will already be escaped */
            outputstr = OidOutputFunctionCall(outfuncoid, val);
            appendStringInfoString(result, outputstr);
            pfree(outputstr as *mut c_void);
        }
        JSONTYPE_CAST => {
            /* outfuncoid refers to a cast function, not an output function */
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
            jsontext = DatumGetTextPP(OidFunctionCall1(outfuncoid, val));
            appendBinaryStringInfo(
                result,
                VARDATA_ANY(jsontext) as *const c_void,
                VARSIZE_ANY_EXHDR(jsontext) as c_int,
            );
            pfree(jsontext as *mut c_void);
        }
        _ => {
            /* special-case text types to save useless palloc/memcpy cycles */
            if outfuncoid == F_TEXTOUT as Oid
                || outfuncoid == F_VARCHAROUT as Oid
                || outfuncoid == F_BPCHAROUT as Oid
            {
                escape_json_text(result, DatumGetPointer(val) as *mut text);
            } else {
                outputstr = OidOutputFunctionCall(outfuncoid, val);
                escape_json(result, outputstr);
                pfree(outputstr as *mut c_void);
            }
        }
    }
}

/*
 * Encode 'value' of datetime type 'typid' into JSON string in ISO format using
 * optionally preallocated buffer 'buf'.  Optional 'tzp' determines time-zone
 * offset (in seconds) in which we want to show timestamptz.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsonEncodeDateTime(
    mut buf: *mut c_char,
    value: Datum,
    typid: Oid,
    tzp: *const c_int,
) -> *mut c_char {
    pg_func!(JsonEncodeDateTime);
    if buf.is_null() {
        buf = palloc((MAXDATELEN + 1) as Size) as *mut c_char;
    }

    /* the case labels are int constants converted to Oid */
    match typid {
        _ if typid == DATEOID as Oid => {
            let date: DateADT;
            /* uninitialized in the C */
            let mut tm: pg_tm = zeroed();

            date = DatumGetDateADT(value);

            /* Same as date_out(), but forcing DateStyle */
            if DATE_NOT_FINITE(date) {
                EncodeSpecialDate(date, buf);
            } else {
                j2date(
                    date.wrapping_add(POSTGRES_EPOCH_JDATE),
                    &raw mut tm.tm_year,
                    &raw mut tm.tm_mon,
                    &raw mut tm.tm_mday,
                );
                EncodeDateOnly(&raw mut tm, USE_XSD_DATES, buf);
            }
        }
        _ if typid == TIMEOID as Oid => {
            let time: TimeADT = DatumGetTimeADT(value);
            /* uninitialized in the C */
            let mut tt: pg_tm = zeroed();
            let tm: *mut pg_tm = &raw mut tt;
            let mut fsec: fsec_t = 0;

            /* Same as time_out(), but forcing DateStyle */
            time2tm(time, tm, &raw mut fsec);
            EncodeTimeOnly(tm, fsec, false, 0, USE_XSD_DATES, buf);
        }
        _ if typid == TIMETZOID as Oid => {
            let time: *mut TimeTzADT = DatumGetTimeTzADTP(value);
            /* uninitialized in the C */
            let mut tt: pg_tm = zeroed();
            let tm: *mut pg_tm = &raw mut tt;
            let mut fsec: fsec_t = 0;
            let mut tz: c_int = 0;

            /* Same as timetz_out(), but forcing DateStyle */
            timetz2tm(time, tm, &raw mut fsec, &raw mut tz);
            EncodeTimeOnly(tm, fsec, true, tz, USE_XSD_DATES, buf);
        }
        _ if typid == TIMESTAMPOID as Oid => {
            let timestamp: Timestamp;
            /* uninitialized in the C */
            let mut tm: pg_tm = zeroed();
            let mut fsec: fsec_t = 0;

            timestamp = DatumGetTimestamp(value);
            /* Same as timestamp_out(), but forcing DateStyle */
            if TIMESTAMP_NOT_FINITE(timestamp) {
                EncodeSpecialTimestamp(timestamp, buf);
            } else if timestamp2tm(
                timestamp,
                null_mut(),
                &raw mut tm,
                &raw mut fsec,
                null_mut(),
                null_mut(),
            ) == 0
            {
                EncodeDateTime(&raw mut tm, fsec, false, 0, null_mut(), USE_XSD_DATES, buf);
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                    errmsg!("timestamp out of range")
                );
            }
        }
        _ if typid == TIMESTAMPTZOID as Oid => {
            let mut timestamp: TimestampTz;
            /* uninitialized in the C */
            let mut tm: pg_tm = zeroed();
            let mut tz: c_int = 0;
            let mut fsec: fsec_t = 0;
            let mut tzn: *const c_char = null_mut();

            timestamp = DatumGetTimestampTz(value);

            /*
             * If a time zone is specified, we apply the time-zone shift,
             * convert timestamptz to pg_tm as if it were without a time
             * zone, and then use the specified time zone for converting
             * the timestamp into a string.
             */
            if !tzp.is_null() {
                tz = *tzp;
                timestamp = timestamp.wrapping_sub((tz as TimestampTz).wrapping_mul(USECS_PER_SEC));
            }

            /* Same as timestamptz_out(), but forcing DateStyle */
            if TIMESTAMP_NOT_FINITE(timestamp) {
                EncodeSpecialTimestamp(timestamp, buf);
            } else if timestamp2tm(
                timestamp,
                if !tzp.is_null() {
                    null_mut()
                } else {
                    &raw mut tz
                },
                &raw mut tm,
                &raw mut fsec,
                if !tzp.is_null() {
                    null_mut()
                } else {
                    &raw mut tzn
                },
                null_mut(),
            ) == 0
            {
                if !tzp.is_null() {
                    tm.tm_isdst = 1; /* set time-zone presence flag */
                }

                EncodeDateTime(&raw mut tm, fsec, true, tz, tzn, USE_XSD_DATES, buf);
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                    errmsg!("timestamp out of range")
                );
            }
        }
        _ => {
            elog!(ERROR, "unknown jsonb value datetime type oid %u", typid);
            /* return NULL; not reached */
        }
    }

    buf
}

/*
 * Process a single dimension of an array.
 * If it's the innermost dimension, output the values, otherwise call
 * ourselves recursively to process the next dimension.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn array_dim_to_json(
    result: StringInfo,
    dim: c_int,
    ndims: c_int,
    dims: *mut c_int,
    vals: *const Datum,
    nulls: *const bool,
    valcount: *mut c_int,
    tcategory: JsonTypeCategory,
    outfuncoid: Oid,
    use_line_feeds: bool,
) {
    let mut i: c_int;
    let sep: *const c_char;

    Assert!(dim < ndims);

    sep = if use_line_feeds {
        c",\n ".as_ptr()
    } else {
        c",".as_ptr()
    };

    appendStringInfoChar(result, b'[' as c_char);

    i = 1;
    while i <= *dims.offset(dim as isize) {
        if i > 1 {
            appendStringInfoString(result, sep);
        }

        if dim + 1 == ndims {
            datum_to_json_internal(
                *vals.offset(*valcount as isize),
                *nulls.offset(*valcount as isize),
                result,
                tcategory,
                outfuncoid,
                false,
            );
            *valcount += 1;
        } else {
            /*
             * Do we want line feeds on inner dimensions of arrays? For now
             * we'll say no.
             */
            array_dim_to_json(
                result,
                dim + 1,
                ndims,
                dims,
                vals,
                nulls,
                valcount,
                tcategory,
                outfuncoid,
                false,
            );
        }
        i += 1;
    }

    appendStringInfoChar(result, b']' as c_char);
}

/*
 * Turn an array into JSON.
 */
unsafe fn array_to_json_internal(array: Datum, result: StringInfo, use_line_feeds: bool) {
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
        appendStringInfoString(result, c"[]".as_ptr());
        return;
    }

    get_typlenbyvalalign(
        element_type,
        &raw mut typlen,
        &raw mut typbyval,
        &raw mut typalign,
    );

    json_categorize_type(element_type, false, &raw mut tcategory, &raw mut outfuncoid);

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

    array_dim_to_json(
        result,
        0,
        ndim,
        dim,
        elements,
        nulls,
        &raw mut count,
        tcategory,
        outfuncoid,
        use_line_feeds,
    );

    pfree(elements as *mut c_void);
    pfree(nulls as *mut c_void);
}

/*
 * Turn a composite / record into JSON.
 * Exported so COPY TO can use it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn composite_to_json(
    composite: Datum,
    result: StringInfo,
    use_line_feeds: bool,
) {
    let td: HeapTupleHeader;
    let tupType: Oid;
    let tupTypmod: int32;
    let tupdesc: TupleDesc;
    let mut tmptup = MaybeUninit::<HeapTupleData>::uninit();
    let tuple: HeapTuple;
    let mut i: c_int;
    let mut needsep: bool = false;
    let sep: *const c_char;
    let seplen: c_int;

    /*
     * We can avoid expensive strlen() calls by precalculating the separator
     * length.
     */
    sep = if use_line_feeds {
        c",\n ".as_ptr()
    } else {
        c",".as_ptr()
    };
    seplen = if use_line_feeds {
        strlen(c",\n ".as_ptr())
    } else {
        strlen(c",".as_ptr())
    } as c_int;

    td = DatumGetHeapTupleHeader(composite);

    /* Extract rowtype info and find a tupdesc */
    tupType = HeapTupleHeaderGetTypeId(td);
    tupTypmod = HeapTupleHeaderGetTypMod(td);
    tupdesc = lookup_rowtype_tupdesc(tupType, tupTypmod);

    /* Build a temporary HeapTuple control structure */
    (*tmptup.as_mut_ptr()).t_len = HeapTupleHeaderGetDatumLength(td);
    (*tmptup.as_mut_ptr()).t_data = td;
    tuple = tmptup.as_mut_ptr();

    appendStringInfoChar(result, b'{' as c_char);

    i = 0;
    while i < (*tupdesc).natts {
        let val: Datum;
        let mut isnull: bool = false;
        let attname: *mut c_char;
        let mut tcategory: JsonTypeCategory = 0;
        let mut outfuncoid: Oid = 0;
        let att: Form_pg_attribute = TupleDescAttr(tupdesc, i);

        if (*att).attisdropped {
            i += 1;
            continue;
        }

        if needsep {
            appendBinaryStringInfo(result, sep as *const c_void, seplen);
        }
        needsep = true;

        attname = NameStr(&raw const (*att).attname);
        escape_json(result, attname);
        appendStringInfoChar(result, b':' as c_char);

        val = heap_getattr(tuple, i + 1, tupdesc, &raw mut isnull);

        if isnull {
            tcategory = JSONTYPE_NULL;
            outfuncoid = InvalidOid;
        } else {
            json_categorize_type(
                (*att).atttypid,
                false,
                &raw mut tcategory,
                &raw mut outfuncoid,
            );
        }

        datum_to_json_internal(val, isnull, result, tcategory, outfuncoid, false);
        i += 1;
    }

    appendStringInfoChar(result, b'}' as c_char);
    ReleaseTupleDesc(tupdesc);
}

/*
 * Append JSON text for "val" to "result".
 *
 * This is just a thin wrapper around datum_to_json.  If the same type will be
 * printed many times, avoid using this; better to do the json_categorize_type
 * lookups only once.
 */
unsafe fn add_json(val: Datum, is_null: bool, result: StringInfo, val_type: Oid, key_scalar: bool) {
    pg_func!(add_json);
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
        json_categorize_type(val_type, false, &raw mut tcategory, &raw mut outfuncoid);
    }

    datum_to_json_internal(val, is_null, result, tcategory, outfuncoid, key_scalar);
}

/*
 * SQL function array_to_json(row)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_to_json(fcinfo: FunctionCallInfo) -> Datum {
    let array: Datum = PG_GETARG_DATUM(fcinfo, 0);
    let mut result = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(result.as_mut_ptr());

    array_to_json_internal(array, result.as_mut_ptr(), false);

    PointerGetDatum(cstring_to_text_with_len(
        (*result.as_ptr()).data,
        (*result.as_ptr()).len,
    ))
}

/*
 * SQL function array_to_json(row, prettybool)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_to_json_pretty(fcinfo: FunctionCallInfo) -> Datum {
    let array: Datum = PG_GETARG_DATUM(fcinfo, 0);
    let use_line_feeds: bool = PG_GETARG_BOOL(fcinfo, 1);
    let mut result = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(result.as_mut_ptr());

    array_to_json_internal(array, result.as_mut_ptr(), use_line_feeds);

    PointerGetDatum(cstring_to_text_with_len(
        (*result.as_ptr()).data,
        (*result.as_ptr()).len,
    ))
}

/*
 * SQL function row_to_json(row)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn row_to_json(fcinfo: FunctionCallInfo) -> Datum {
    let array: Datum = PG_GETARG_DATUM(fcinfo, 0);
    let mut result = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(result.as_mut_ptr());

    composite_to_json(array, result.as_mut_ptr(), false);

    PointerGetDatum(cstring_to_text_with_len(
        (*result.as_ptr()).data,
        (*result.as_ptr()).len,
    ))
}

/*
 * SQL function row_to_json(row, prettybool)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn row_to_json_pretty(fcinfo: FunctionCallInfo) -> Datum {
    let array: Datum = PG_GETARG_DATUM(fcinfo, 0);
    let use_line_feeds: bool = PG_GETARG_BOOL(fcinfo, 1);
    let mut result = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(result.as_mut_ptr());

    composite_to_json(array, result.as_mut_ptr(), use_line_feeds);

    PointerGetDatum(cstring_to_text_with_len(
        (*result.as_ptr()).data,
        (*result.as_ptr()).len,
    ))
}

/*
 * Is the given type immutable when coming out of a JSON context?
 *
 * At present, datetimes are all considered mutable, because they
 * depend on timezone.  XXX we should also drill down into objects
 * and arrays, but do not.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_json_is_immutable(typoid: Oid) -> bool {
    let mut tcategory: JsonTypeCategory = 0;
    let mut outfuncoid: Oid = 0;

    json_categorize_type(typoid, false, &raw mut tcategory, &raw mut outfuncoid);

    match tcategory {
        JSONTYPE_BOOL | JSONTYPE_JSON | JSONTYPE_JSONB | JSONTYPE_NULL => {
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
 * SQL function to_json(anyvalue)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_json(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(to_json);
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

    json_categorize_type(val_type, false, &raw mut tcategory, &raw mut outfuncoid);

    datum_to_json(val, tcategory, outfuncoid)
}

/*
 * Turn a Datum into JSON text.
 *
 * tcategory and outfuncoid are from a previous call to json_categorize_type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn datum_to_json(
    val: Datum,
    tcategory: JsonTypeCategory,
    outfuncoid: Oid,
) -> Datum {
    let mut result = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(result.as_mut_ptr());
    datum_to_json_internal(
        val,
        false,
        result.as_mut_ptr(),
        tcategory,
        outfuncoid,
        false,
    );

    PointerGetDatum(cstring_to_text_with_len(
        (*result.as_ptr()).data,
        (*result.as_ptr()).len,
    ))
}

/*
 * json_agg transition function
 *
 * aggregate input column as a json array value.
 */
unsafe fn json_agg_transfn_worker(fcinfo: FunctionCallInfo, absent_on_null: bool) -> Datum {
    pg_func!(json_agg_transfn_worker);
    /* uninitialized in the C; Rust needs a value before &raw mut */
    let mut aggcontext: MemoryContext = null_mut();
    let oldcontext: MemoryContext;
    let state: *mut JsonAggState;
    let val: Datum;

    if AggCheckCallContext(fcinfo, &raw mut aggcontext) == 0 {
        /* cannot be called directly because of internal-type argument */
        elog!(ERROR, "json_agg_transfn called in non-aggregate context");
    }

    if PG_ARGISNULL(fcinfo, 0) {
        let arg_type: Oid = get_fn_expr_argtype((*fcinfo).flinfo, 1);

        if arg_type == InvalidOid {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("could not determine input data type")
            );
        }

        /*
         * Make this state object in a context where it will persist for the
         * duration of the aggregate call.  MemoryContextSwitchTo is only
         * needed the first time, as the StringInfo routines make sure they
         * use the right context to enlarge the object if necessary.
         */
        oldcontext = MemoryContextSwitchTo(aggcontext);
        state = palloc_object::<JsonAggState>();
        (*state).str = makeStringInfo();
        MemoryContextSwitchTo(oldcontext);

        appendStringInfoChar((*state).str, b'[' as c_char);
        json_categorize_type(
            arg_type,
            false,
            &raw mut (*state).val_category,
            &raw mut (*state).val_output_func,
        );
    } else {
        state = PG_GETARG_POINTER(fcinfo, 0) as *mut JsonAggState;
    }

    if absent_on_null && PG_ARGISNULL(fcinfo, 1) {
        return PointerGetDatum(state);
    }

    if (*(*state).str).len > 1 {
        appendStringInfoString((*state).str, c", ".as_ptr());
    }

    /* fast path for NULLs */
    if PG_ARGISNULL(fcinfo, 1) {
        datum_to_json_internal(
            0 as Datum,
            true,
            (*state).str,
            JSONTYPE_NULL,
            InvalidOid,
            false,
        );
        return PointerGetDatum(state);
    }

    val = PG_GETARG_DATUM(fcinfo, 1);

    /* add some whitespace if structured type and not first item */
    if !PG_ARGISNULL(fcinfo, 0)
        && (*(*state).str).len > 1
        && ((*state).val_category == JSONTYPE_ARRAY || (*state).val_category == JSONTYPE_COMPOSITE)
    {
        appendStringInfoString((*state).str, c"\n ".as_ptr());
    }

    datum_to_json_internal(
        val,
        false,
        (*state).str,
        (*state).val_category,
        (*state).val_output_func,
        false,
    );

    /*
     * The transition type for json_agg() is declared to be "internal", which
     * is a pass-by-value type the same size as a pointer.  So we can safely
     * pass the JsonAggState pointer through nodeAgg.c's machinations.
     */
    PointerGetDatum(state)
}

/*
 * json_agg aggregate function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_agg_transfn(fcinfo: FunctionCallInfo) -> Datum {
    json_agg_transfn_worker(fcinfo, false)
}

/*
 * json_agg_strict aggregate function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_agg_strict_transfn(fcinfo: FunctionCallInfo) -> Datum {
    json_agg_transfn_worker(fcinfo, true)
}

/*
 * json_agg final function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_agg_finalfn(fcinfo: FunctionCallInfo) -> Datum {
    let state: *mut JsonAggState;

    /* cannot be called directly because of internal-type argument */
    Assert!(AggCheckCallContext(fcinfo, null_mut()) != 0);

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut JsonAggState
    };

    /* NULL result for no rows in, as is standard with aggregates */
    if state.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    /* Else return state with appropriate array terminator added */
    PointerGetDatum(catenate_stringinfo_string((*state).str, c"]".as_ptr()))
}

/* Functions implementing hash table for key uniqueness check */
unsafe extern "C" fn json_unique_hash(key: *const c_void, keysize: Size) -> uint32 {
    let _ = keysize;
    let entry: *const JsonUniqueHashEntry = key as *const JsonUniqueHashEntry;
    /* object_id (int) is converted to the uint32 parameter */
    let mut hash: uint32 = hash_bytes_uint32((*entry).object_id as uint32);

    hash ^= hash_bytes((*entry).key as *const c_uchar, (*entry).key_len);

    hash
}

unsafe extern "C" fn json_unique_hash_match(
    key1: *const c_void,
    key2: *const c_void,
    keysize: Size,
) -> c_int {
    let _ = keysize;
    let entry1: *const JsonUniqueHashEntry = key1 as *const JsonUniqueHashEntry;
    let entry2: *const JsonUniqueHashEntry = key2 as *const JsonUniqueHashEntry;

    if (*entry1).object_id != (*entry2).object_id {
        return if (*entry1).object_id > (*entry2).object_id {
            1
        } else {
            -1
        };
    }

    if (*entry1).key_len != (*entry2).key_len {
        return if (*entry1).key_len > (*entry2).key_len {
            1
        } else {
            -1
        };
    }

    /* key_len (int) is converted to strncmp's size_t */
    strncmp((*entry1).key, (*entry2).key, (*entry1).key_len as usize)
}

/*
 * Uniqueness detection support.
 *
 * In order to detect uniqueness during building or parsing of a JSON
 * object, we maintain a hash table of key names already seen.
 */
unsafe fn json_unique_check_init(cxt: *mut JsonUniqueCheckState) {
    let mut ctl = MaybeUninit::<HASHCTL>::uninit();

    memset(ctl.as_mut_ptr() as *mut c_void, 0, size_of::<HASHCTL>());
    (*ctl.as_mut_ptr()).keysize = size_of::<JsonUniqueHashEntry>();
    (*ctl.as_mut_ptr()).entrysize = size_of::<JsonUniqueHashEntry>();
    (*ctl.as_mut_ptr()).hcxt = CurrentMemoryContext;
    (*ctl.as_mut_ptr()).hash = Some(json_unique_hash);
    (*ctl.as_mut_ptr()).match_ = Some(json_unique_hash_match);

    *cxt = hash_create(
        c"json object hashtable".as_ptr(),
        32,
        ctl.as_ptr(),
        HASH_ELEM | HASH_CONTEXT | HASH_FUNCTION | HASH_COMPARE,
    );
}

unsafe fn json_unique_builder_init(cxt: *mut JsonUniqueBuilderState) {
    json_unique_check_init(&raw mut (*cxt).check);
    (*cxt).mcxt = CurrentMemoryContext;
    (*cxt).skipped_keys.data = null_mut();
}

unsafe fn json_unique_check_key(
    cxt: *mut JsonUniqueCheckState,
    key: *const c_char,
    object_id: c_int,
) -> bool {
    let mut entry = MaybeUninit::<JsonUniqueHashEntry>::uninit();
    let mut found: bool = false;

    (*entry.as_mut_ptr()).key = key;
    (*entry.as_mut_ptr()).key_len = strlen(key) as c_int;
    (*entry.as_mut_ptr()).object_id = object_id;

    let _ = hash_search(
        *cxt,
        entry.as_ptr() as *const c_void,
        HASH_ENTER,
        &raw mut found,
    );

    !found
}

/*
 * On-demand initialization of a throwaway StringInfo.  This is used to
 * read a key name that we don't need to store in the output object, for
 * duplicate key detection when the value is NULL.
 */
unsafe fn json_unique_builder_get_throwawaybuf(cxt: *mut JsonUniqueBuilderState) -> StringInfo {
    let out: StringInfo = &raw mut (*cxt).skipped_keys;

    if (*out).data.is_null() {
        let oldcxt: MemoryContext = MemoryContextSwitchTo((*cxt).mcxt);

        initStringInfo(out);
        MemoryContextSwitchTo(oldcxt);
    } else {
        /* Just reset the string to empty */
        (*out).len = 0;
    }

    out
}

/*
 * json_object_agg transition function.
 *
 * aggregate two input columns as a single json object value.
 */
unsafe fn json_object_agg_transfn_worker(
    fcinfo: FunctionCallInfo,
    absent_on_null: bool,
    unique_keys: bool,
) -> Datum {
    pg_func!(json_object_agg_transfn_worker);
    /* uninitialized in the C; Rust needs a value before &raw mut */
    let mut aggcontext: MemoryContext = null_mut();
    let oldcontext: MemoryContext;
    let state: *mut JsonAggState;
    let out: StringInfo;
    let mut arg: Datum;
    let skip: bool;
    let key_offset: c_int;

    if AggCheckCallContext(fcinfo, &raw mut aggcontext) == 0 {
        /* cannot be called directly because of internal-type argument */
        elog!(
            ERROR,
            "json_object_agg_transfn called in non-aggregate context"
        );
    }

    if PG_ARGISNULL(fcinfo, 0) {
        let mut arg_type: Oid;

        /*
         * Make the StringInfo in a context where it will persist for the
         * duration of the aggregate call. Switching context is only needed
         * for this initial step, as the StringInfo and dynahash routines make
         * sure they use the right context to enlarge the object if necessary.
         */
        oldcontext = MemoryContextSwitchTo(aggcontext);
        state = palloc_object::<JsonAggState>();
        (*state).str = makeStringInfo();
        if unique_keys {
            json_unique_builder_init(&raw mut (*state).unique_check);
        } else {
            memset(
                (&raw mut (*state).unique_check) as *mut c_void,
                0,
                size_of::<JsonUniqueBuilderState>(),
            );
        }
        MemoryContextSwitchTo(oldcontext);

        arg_type = get_fn_expr_argtype((*fcinfo).flinfo, 1);

        if arg_type == InvalidOid {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("could not determine data type for argument %d", 1 as c_int)
            );
        }

        json_categorize_type(
            arg_type,
            false,
            &raw mut (*state).key_category,
            &raw mut (*state).key_output_func,
        );

        arg_type = get_fn_expr_argtype((*fcinfo).flinfo, 2);

        if arg_type == InvalidOid {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("could not determine data type for argument %d", 2 as c_int)
            );
        }

        json_categorize_type(
            arg_type,
            false,
            &raw mut (*state).val_category,
            &raw mut (*state).val_output_func,
        );

        appendStringInfoString((*state).str, c"{ ".as_ptr());
    } else {
        state = PG_GETARG_POINTER(fcinfo, 0) as *mut JsonAggState;
    }

    /*
     * Note: since json_object_agg() is declared as taking type "any", the
     * parser will not do any type conversion on unknown-type literals (that
     * is, undecorated strings or NULLs).  Such values will arrive here as
     * type UNKNOWN, which fortunately does not matter to us, since
     * unknownout() works fine.
     */

    if PG_ARGISNULL(fcinfo, 1) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
            errmsg!("null value not allowed for object key")
        );
    }

    /* Skip null values if absent_on_null */
    skip = absent_on_null && PG_ARGISNULL(fcinfo, 2);

    if skip {
        /*
         * We got a NULL value and we're not storing those; if we're not
         * testing key uniqueness, we're done.  If we are, use the throwaway
         * buffer to store the key name so that we can check it.
         */
        if !unique_keys {
            return PointerGetDatum(state);
        }

        out = json_unique_builder_get_throwawaybuf(&raw mut (*state).unique_check);
    } else {
        out = (*state).str;

        /*
         * Append comma delimiter only if we have already output some fields
         * after the initial string "{ ".
         */
        if (*out).len > 2 {
            appendStringInfoString(out, c", ".as_ptr());
        }
    }

    arg = PG_GETARG_DATUM(fcinfo, 1);

    key_offset = (*out).len;

    datum_to_json_internal(
        arg,
        false,
        out,
        (*state).key_category,
        (*state).key_output_func,
        true,
    );

    if unique_keys {
        /*
         * Copy the key first, instead of pointing into the buffer. It will be
         * added to the hash table, but the buffer may get reallocated as
         * we're appending more data to it. That would invalidate pointers to
         * keys in the current buffer.
         */
        let key: *const c_char =
            MemoryContextStrdup(aggcontext, (*out).data.offset(key_offset as isize));

        if !json_unique_check_key(&raw mut (*state).unique_check.check, key, 0) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_JSON_OBJECT_KEY_VALUE),
                errmsg!("duplicate JSON object key value: %s", key)
            );
        }

        if skip {
            return PointerGetDatum(state);
        }
    }

    appendStringInfoString((*state).str, c" : ".as_ptr());

    if PG_ARGISNULL(fcinfo, 2) {
        arg = 0 as Datum;
    } else {
        arg = PG_GETARG_DATUM(fcinfo, 2);
    }

    datum_to_json_internal(
        arg,
        PG_ARGISNULL(fcinfo, 2),
        (*state).str,
        (*state).val_category,
        (*state).val_output_func,
        false,
    );

    PointerGetDatum(state)
}

/*
 * json_object_agg aggregate function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_object_agg_transfn(fcinfo: FunctionCallInfo) -> Datum {
    json_object_agg_transfn_worker(fcinfo, false, false)
}

/*
 * json_object_agg_strict aggregate function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_object_agg_strict_transfn(fcinfo: FunctionCallInfo) -> Datum {
    json_object_agg_transfn_worker(fcinfo, true, false)
}

/*
 * json_object_agg_unique aggregate function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_object_agg_unique_transfn(fcinfo: FunctionCallInfo) -> Datum {
    json_object_agg_transfn_worker(fcinfo, false, true)
}

/*
 * json_object_agg_unique_strict aggregate function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_object_agg_unique_strict_transfn(fcinfo: FunctionCallInfo) -> Datum {
    json_object_agg_transfn_worker(fcinfo, true, true)
}

/*
 * json_object_agg final function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_object_agg_finalfn(fcinfo: FunctionCallInfo) -> Datum {
    let state: *mut JsonAggState;

    /* cannot be called directly because of internal-type argument */
    Assert!(AggCheckCallContext(fcinfo, null_mut()) != 0);

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut JsonAggState
    };

    /* NULL result for no rows in, as is standard with aggregates */
    if state.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    /* Else return state with appropriate object terminator added */
    PointerGetDatum(catenate_stringinfo_string((*state).str, c" }".as_ptr()))
}

/*
 * Helper function for aggregates: return given StringInfo's contents plus
 * specified trailing string, as a text datum.  We need this because aggregate
 * final functions are not allowed to modify the aggregate state.
 */
unsafe fn catenate_stringinfo_string(buffer: StringInfo, addon: *const c_char) -> *mut text {
    /* custom version of cstring_to_text_with_len */
    let buflen: c_int = (*buffer).len;
    let addlen: c_int = strlen(addon) as c_int;
    /* the int sum is converted to palloc's Size */
    let result: *mut text =
        palloc(buflen.wrapping_add(addlen).wrapping_add(VARHDRSZ) as Size) as *mut text;

    SET_VARSIZE(
        result,
        buflen.wrapping_add(addlen).wrapping_add(VARHDRSZ) as Size,
    );
    memcpy(
        VARDATA(result) as *mut c_void,
        (*buffer).data as *const c_void,
        buflen as usize,
    );
    memcpy(
        VARDATA(result).offset(buflen as isize) as *mut c_void,
        addon as *const c_void,
        addlen as usize,
    );

    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_build_object_worker(
    nargs: c_int,
    args: *const Datum,
    nulls: *const bool,
    types: *const Oid,
    absent_on_null: bool,
    unique_keys: bool,
) -> Datum {
    pg_func!(json_build_object_worker);
    let mut i: c_int;
    let mut sep: *const c_char = c"".as_ptr();
    let result: StringInfo;
    let mut unique_check = MaybeUninit::<JsonUniqueBuilderState>::uninit();

    if nargs % 2 != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("argument list must have even number of elements"),
            /* translator: %s is a SQL function name */
            errhint!(
                "The arguments of %s must consist of alternating keys and values.",
                c"json_build_object()".as_ptr()
            )
        );
    }

    result = makeStringInfo();

    appendStringInfoChar(result, b'{' as c_char);

    if unique_keys {
        json_unique_builder_init(unique_check.as_mut_ptr());
    }

    i = 0;
    while i < nargs {
        let out: StringInfo;
        let skip: bool;
        let key_offset: c_int;

        /* Skip null values if absent_on_null */
        skip = absent_on_null && *nulls.offset((i + 1) as isize);

        if skip {
            /* If key uniqueness check is needed we must save skipped keys */
            if !unique_keys {
                i += 2;
                continue;
            }

            out = json_unique_builder_get_throwawaybuf(unique_check.as_mut_ptr());
        } else {
            appendStringInfoString(result, sep);
            sep = c", ".as_ptr();
            out = result;
        }

        /* process key */
        if *nulls.offset(i as isize) {
            ereport!(
                ERROR,
                errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                errmsg!("null value not allowed for object key")
            );
        }

        /* save key offset before appending it */
        key_offset = (*out).len;

        add_json(
            *args.offset(i as isize),
            false,
            out,
            *types.offset(i as isize),
            true,
        );

        if unique_keys {
            /*
             * check key uniqueness after key appending
             *
             * Copy the key first, instead of pointing into the buffer. It
             * will be added to the hash table, but the buffer may get
             * reallocated as we're appending more data to it. That would
             * invalidate pointers to keys in the current buffer.
             */
            let key: *const c_char = pstrdup((*out).data.offset(key_offset as isize));

            if !json_unique_check_key(&raw mut (*unique_check.as_mut_ptr()).check, key, 0) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DUPLICATE_JSON_OBJECT_KEY_VALUE),
                    errmsg!("duplicate JSON object key value: %s", key)
                );
            }

            if skip {
                i += 2;
                continue;
            }
        }

        appendStringInfoString(result, c" : ".as_ptr());

        /* process value */
        add_json(
            *args.offset((i + 1) as isize),
            *nulls.offset((i + 1) as isize),
            result,
            *types.offset((i + 1) as isize),
            false,
        );
        i += 2;
    }

    appendStringInfoChar(result, b'}' as c_char);

    PointerGetDatum(cstring_to_text_with_len((*result).data, (*result).len))
}

/*
 * SQL function json_build_object(variadic "any")
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_build_object(fcinfo: FunctionCallInfo) -> Datum {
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

    json_build_object_worker(nargs, args, nulls, types, false, false)
}

/*
 * degenerate case of json_build_object where it gets 0 arguments.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_build_object_noargs(fcinfo: FunctionCallInfo) -> Datum {
    let _ = fcinfo;
    PointerGetDatum(cstring_to_text_with_len(c"{}".as_ptr(), 2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_build_array_worker(
    nargs: c_int,
    args: *const Datum,
    nulls: *const bool,
    types: *const Oid,
    absent_on_null: bool,
) -> Datum {
    let mut i: c_int;
    let mut sep: *const c_char = c"".as_ptr();
    let mut result = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(result.as_mut_ptr());

    appendStringInfoChar(result.as_mut_ptr(), b'[' as c_char);

    i = 0;
    while i < nargs {
        if absent_on_null && *nulls.offset(i as isize) {
            i += 1;
            continue;
        }

        appendStringInfoString(result.as_mut_ptr(), sep);
        sep = c", ".as_ptr();
        add_json(
            *args.offset(i as isize),
            *nulls.offset(i as isize),
            result.as_mut_ptr(),
            *types.offset(i as isize),
            false,
        );
        i += 1;
    }

    appendStringInfoChar(result.as_mut_ptr(), b']' as c_char);

    PointerGetDatum(cstring_to_text_with_len(
        (*result.as_ptr()).data,
        (*result.as_ptr()).len,
    ))
}

/*
 * SQL function json_build_array(variadic "any")
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_build_array(fcinfo: FunctionCallInfo) -> Datum {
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

    json_build_array_worker(nargs, args, nulls, types, false)
}

/*
 * degenerate case of json_build_array where it gets 0 arguments.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_build_array_noargs(fcinfo: FunctionCallInfo) -> Datum {
    let _ = fcinfo;
    PointerGetDatum(cstring_to_text_with_len(c"[]".as_ptr(), 2))
}

/*
 * SQL function json_object(text[])
 *
 * take a one or two dimensional array of text as key/value pairs
 * for a json object.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_object(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(json_object);
    let in_array: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let ndims: c_int = ARR_NDIM(in_array);
    let mut result = MaybeUninit::<StringInfoData>::uninit();
    let mut in_datums: *mut Datum = null_mut();
    let mut in_nulls: *mut bool = null_mut();
    let mut in_count: c_int = 0;
    let count: c_int;
    let mut i: c_int;
    let rval: *mut text;

    match ndims {
        0 => {
            return CStringGetTextDatum(c"{}".as_ptr());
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

    initStringInfo(result.as_mut_ptr());

    appendStringInfoChar(result.as_mut_ptr(), b'{' as c_char);

    i = 0;
    while i < count {
        if *in_nulls.offset((i * 2) as isize) {
            ereport!(
                ERROR,
                errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                errmsg!("null value not allowed for object key")
            );
        }

        if i > 0 {
            appendStringInfoString(result.as_mut_ptr(), c", ".as_ptr());
        }
        escape_json_text(
            result.as_mut_ptr(),
            DatumGetPointer(*in_datums.offset((i * 2) as isize)) as *mut text,
        );
        appendStringInfoString(result.as_mut_ptr(), c" : ".as_ptr());
        if *in_nulls.offset((i * 2 + 1) as isize) {
            appendStringInfoString(result.as_mut_ptr(), c"null".as_ptr());
        } else {
            escape_json_text(
                result.as_mut_ptr(),
                DatumGetPointer(*in_datums.offset((i * 2 + 1) as isize)) as *mut text,
            );
        }
        i += 1;
    }

    appendStringInfoChar(result.as_mut_ptr(), b'}' as c_char);

    pfree(in_datums as *mut c_void);
    pfree(in_nulls as *mut c_void);

    rval = cstring_to_text_with_len((*result.as_ptr()).data, (*result.as_ptr()).len);
    pfree((*result.as_ptr()).data as *mut c_void);

    PointerGetDatum(rval)
}

/*
 * SQL function json_object(text[], text[])
 *
 * take separate key and value arrays of text to construct a json object
 * pairwise.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_object_two_arg(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(json_object_two_arg);
    let key_array: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let val_array: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 1);
    let nkdims: c_int = ARR_NDIM(key_array);
    let nvdims: c_int = ARR_NDIM(val_array);
    let mut result = MaybeUninit::<StringInfoData>::uninit();
    let mut key_datums: *mut Datum = null_mut();
    let mut val_datums: *mut Datum = null_mut();
    let mut key_nulls: *mut bool = null_mut();
    let mut val_nulls: *mut bool = null_mut();
    let mut key_count: c_int = 0;
    let mut val_count: c_int = 0;
    let mut i: c_int;
    let rval: *mut text;

    if nkdims > 1 || nkdims != nvdims {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
            errmsg!("wrong number of array subscripts")
        );
    }

    if nkdims == 0 {
        return CStringGetTextDatum(c"{}".as_ptr());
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

    initStringInfo(result.as_mut_ptr());

    appendStringInfoChar(result.as_mut_ptr(), b'{' as c_char);

    i = 0;
    while i < key_count {
        if *key_nulls.offset(i as isize) {
            ereport!(
                ERROR,
                errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                errmsg!("null value not allowed for object key")
            );
        }

        if i > 0 {
            appendStringInfoString(result.as_mut_ptr(), c", ".as_ptr());
        }
        escape_json_text(
            result.as_mut_ptr(),
            DatumGetPointer(*key_datums.offset(i as isize)) as *mut text,
        );
        appendStringInfoString(result.as_mut_ptr(), c" : ".as_ptr());
        if *val_nulls.offset(i as isize) {
            appendStringInfoString(result.as_mut_ptr(), c"null".as_ptr());
        } else {
            escape_json_text(
                result.as_mut_ptr(),
                DatumGetPointer(*val_datums.offset(i as isize)) as *mut text,
            );
        }
        i += 1;
    }

    appendStringInfoChar(result.as_mut_ptr(), b'}' as c_char);

    pfree(key_datums as *mut c_void);
    pfree(key_nulls as *mut c_void);
    pfree(val_datums as *mut c_void);
    pfree(val_nulls as *mut c_void);

    rval = cstring_to_text_with_len((*result.as_ptr()).data, (*result.as_ptr()).len);
    pfree((*result.as_ptr()).data as *mut c_void);

    PointerGetDatum(rval)
}

/*
 * escape_json_char
 *		Inline helper function for escape_json* functions
 */
#[inline(always)]
unsafe fn escape_json_char(buf: StringInfo, c: c_char) {
    /* the case labels are ASCII, so matching on the byte works for either signedness */
    match c as u8 {
        b'\x08' => {
            appendStringInfoString(buf, c"\\b".as_ptr());
        }
        b'\x0c' => {
            appendStringInfoString(buf, c"\\f".as_ptr());
        }
        b'\n' => {
            appendStringInfoString(buf, c"\\n".as_ptr());
        }
        b'\r' => {
            appendStringInfoString(buf, c"\\r".as_ptr());
        }
        b'\t' => {
            appendStringInfoString(buf, c"\\t".as_ptr());
        }
        b'"' => {
            appendStringInfoString(buf, c"\\\"".as_ptr());
        }
        b'\\' => {
            appendStringInfoString(buf, c"\\\\".as_ptr());
        }
        _ => {
            if (c as c_uchar) < b' ' {
                /*
                 * The C passes (int) c to %x, which reads it as an unsigned
                 * int; c is 0..31 here, so the value is the same.
                 */
                appendStringInfo!(buf, "\\u%04x", c as c_int as c_uint);
            } else {
                appendStringInfoCharMacro(buf, c);
            }
        }
    }
}

/*
 * escape_json
 *		Produce a JSON string literal, properly escaping the NUL-terminated
 *		cstring.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn escape_json(buf: StringInfo, mut str: *const c_char) {
    appendStringInfoCharMacro(buf, b'"' as c_char);

    while *str != b'\0' as c_char {
        escape_json_char(buf, *str);
        str = str.add(1);
    }

    appendStringInfoCharMacro(buf, b'"' as c_char);
}

/*
 * Define the number of bytes that escape_json_with_len will look ahead in the
 * input string before flushing the input string to the destination buffer.
 * Looking ahead too far could result in cachelines being evicted that will
 * need to be reloaded in order to perform the appendBinaryStringInfo call.
 * Smaller values will result in a larger number of calls to
 * appendBinaryStringInfo and introduce additional function call overhead.
 * Values larger than the size of L1d cache will likely result in worse
 * performance.
 */
const ESCAPE_JSON_FLUSH_AFTER: c_int = 512;

/*
 * PERF: helper for the fast path of escape_json_with_len (no counterpart in
 * 19.0).  True when one of the 'len' bytes at 's' is one that
 * escape_json_char rewrites: a byte <= 0x1F, '"' or '\\'.  Every other byte,
 * including those >= 0x80, escape_json_char appends unchanged.
 */
#[inline(always)]
unsafe fn json_needs_escape(s: *const u8, len: usize) -> bool {
    #[inline(always)]
    fn special(c: u8) -> bool {
        c <= 0x1F || c == b'"' || c == b'\\'
    }

    let vsize = size_of::<Vector8>();
    let mut i: usize = 0;

    if len >= vsize {
        let mut chunk: Vector8 = zeroed();

        while i + vsize <= len {
            vector8_load(&raw mut chunk, s.add(i));
            if vector8_has_le(chunk, 0x1F) | vector8_has(chunk, b'"') | vector8_has(chunk, b'\\') {
                return true;
            }
            i += vsize;
        }
        if i < len {
            /* the last, overlapping, chunk: re-checks some clean bytes */
            vector8_load(&raw mut chunk, s.add(len - vsize));
            return vector8_has_le(chunk, 0x1F)
                | vector8_has(chunk, b'"')
                | vector8_has(chunk, b'\\');
        }
        return false;
    }
    while i < len {
        if special(*s.add(i)) {
            return true;
        }
        i += 1;
    }
    false
}

/*
 * escape_json_with_len
 *		Produce a JSON string literal, properly escaping the possibly not
 *		NUL-terminated characters in 'str'.  'len' defines the number of bytes
 *		from 'str' to process.
 */
/* copypos is set before the per-byte loop as in the C, though the exit from
 * that loop does not read it again */
#[allow(unused_assignments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn escape_json_with_len(buf: StringInfo, str: *const c_char, len: c_int) {
    let vlen: c_int;

    Assert!(len >= 0);

    /*
     * Since we know the minimum length we'll need to append, let's just
     * enlarge the buffer now rather than incrementally making more space when
     * we run out.  Add two extra bytes for the enclosing quotes.
     */
    enlargeStringInfo(buf, len.wrapping_add(2));

    /*
     * PERF: 19.0 always runs the loop below, which for strings shorter than
     * sizeof(Vector8) (most keys and many values) appends one byte at a time
     * through escape_json_char, and for longer ones still copies each clean
     * run with appendBinaryStringInfo (a call to enlargeStringInfo and to
     * memcpy).  When no byte of the string needs escaping, the output of
     * that loop is the opening quote, the bytes unchanged and the closing
     * quote; enlargeStringInfo above has already reserved len + 2 bytes and
     * the terminating NUL, so write exactly that straight into the buffer.
     * Strings with any byte to escape take 19.0's loop unchanged.
     */
    if !json_needs_escape(str.cast::<u8>(), len as usize) {
        let dst = (*buf).data.offset((*buf).len as isize);

        *dst = b'"' as c_char;
        core::ptr::copy_nonoverlapping(str, dst.add(1), len as usize);
        *dst.add(len as usize + 1) = b'"' as c_char;
        *dst.add(len as usize + 2) = b'\0' as c_char;
        (*buf).len += len + 2;
        return;
    }

    /*
     * Figure out how many bytes to process using SIMD.  Round 'len' down to
     * the previous multiple of sizeof(Vector8), assuming that's a power-of-2.
     */
    vlen = len & (!(size_of::<Vector8>() - 1)) as c_int;

    appendStringInfoCharMacro(buf, b'"' as c_char);

    let mut i: c_int = 0;
    let mut copypos: c_int = 0;
    'done: loop {
        /*
         * To speed this up, try searching sizeof(Vector8) bytes at once for
         * special characters that we need to escape.  When we find one, we
         * fall out of the Vector8 loop and copy the portion we've vector
         * searched and then we process sizeof(Vector8) bytes one byte at a
         * time.  Once done, come back and try doing vector searching again.
         * We'll also process any remaining bytes at the tail end of the
         * string byte-by-byte.  This optimization assumes that most chunks of
         * sizeof(Vector8) bytes won't contain any special characters.
         */
        while i < vlen {
            /* uninitialized in the C; filled by vector8_load */
            let mut chunk: Vector8 = zeroed();

            vector8_load(&raw mut chunk, str.offset(i as isize) as *const uint8);

            /*
             * Break on anything less than ' ' or if we find a '"' or '\\'.
             * Those need special handling.  That's done in the per-byte loop.
             */
            if vector8_has_le(chunk, 0x1F as c_uchar)
                || vector8_has(chunk, b'"' as c_uchar)
                || vector8_has(chunk, b'\\' as c_uchar)
            {
                break;
            }

            /* #ifdef ESCAPE_JSON_FLUSH_AFTER: it is defined above */

            /*
             * Flush what's been checked so far out to the destination buffer
             * every so often to avoid having to re-read cachelines when
             * escaping large strings.
             */
            if i - copypos >= ESCAPE_JSON_FLUSH_AFTER {
                appendBinaryStringInfo(
                    buf,
                    str.offset(copypos as isize) as *const c_void,
                    i - copypos,
                );
                copypos = i;
            }
            /* i += sizeof(Vector8): the size_t sum is converted back to int */
            i = (i as usize + size_of::<Vector8>()) as c_int;
        }

        /*
         * Write to the destination up to the point that we've vector searched
         * so far.  Do this only when switching into per-byte mode rather than
         * once every sizeof(Vector8) bytes.
         */
        if copypos < i {
            appendBinaryStringInfo(
                buf,
                str.offset(copypos as isize) as *const c_void,
                i - copypos,
            );
            copypos = i;
        }

        /*
         * Per-byte loop for Vector8s containing special chars and for
         * processing the tail of the string.
         */
        let mut b: c_int = 0;
        /* b is converted to size_t for the comparison */
        while (b as usize) < size_of::<Vector8>() {
            /* check if we've finished */
            if i == len {
                break 'done;
            }

            Assert!(i < len);

            escape_json_char(buf, *str.offset(i as isize));
            i += 1;
            b += 1;
        }

        copypos = i;
        /* We're not done yet.  Try the vector search again. */
    }

    /* done: */
    appendStringInfoCharMacro(buf, b'"' as c_char);
}

/*
 * escape_json_text
 *		Append 'txt' onto 'buf' and escape using escape_json_with_len.
 *
 * This is more efficient than calling text_to_cstring and appending the
 * result as that could require an additional palloc and memcpy.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn escape_json_text(buf: StringInfo, txt: *const text) {
    /* must cast away the const, unfortunately */
    let tunpacked: *mut text = pg_detoast_datum_packed(txt as *mut text);
    let len: c_int = VARSIZE_ANY_EXHDR(tunpacked) as c_int;
    let str: *mut c_char;

    str = VARDATA_ANY(tunpacked);

    escape_json_with_len(buf, str, len);

    /* pfree any detoasted values */
    if !core::ptr::eq(tunpacked, txt) {
        pfree(tunpacked as *mut c_void);
    }
}

/* Semantic actions for key uniqueness check */
unsafe extern "C" fn json_unique_object_start(_state: *mut c_void) -> JsonParseErrorType {
    let state: *mut JsonUniqueParsingState = _state as *mut JsonUniqueParsingState;
    let entry: *mut JsonUniqueStackEntry;

    if !(*state).unique {
        return JSON_SUCCESS;
    }

    /* push object entry to stack */
    entry = palloc_object::<JsonUniqueStackEntry>();
    (*entry).object_id = (*state).id_counter;
    (*state).id_counter = (*state).id_counter.wrapping_add(1);
    (*entry).parent = (*state).stack;
    (*state).stack = entry;

    JSON_SUCCESS
}

unsafe extern "C" fn json_unique_object_end(_state: *mut c_void) -> JsonParseErrorType {
    let state: *mut JsonUniqueParsingState = _state as *mut JsonUniqueParsingState;
    let entry: *mut JsonUniqueStackEntry;

    if !(*state).unique {
        return JSON_SUCCESS;
    }

    entry = (*state).stack;
    (*state).stack = (*entry).parent; /* pop object from stack */
    pfree(entry as *mut c_void);
    JSON_SUCCESS
}

unsafe extern "C" fn json_unique_object_field_start(
    _state: *mut c_void,
    field: *mut c_char,
    isnull: bool,
) -> JsonParseErrorType {
    let _ = isnull;
    let state: *mut JsonUniqueParsingState = _state as *mut JsonUniqueParsingState;
    let mut entry: *mut JsonUniqueStackEntry;

    if !(*state).unique {
        return JSON_SUCCESS;
    }

    /* find key collision in the current object */
    if json_unique_check_key(&raw mut (*state).check, field, (*(*state).stack).object_id) {
        return JSON_SUCCESS;
    }

    (*state).unique = false;

    /* pop all objects entries */
    loop {
        entry = (*state).stack;
        if entry.is_null() {
            break;
        }
        (*state).stack = (*entry).parent;
        pfree(entry as *mut c_void);
    }
    JSON_SUCCESS
}

/* Validate JSON text and additionally check key uniqueness */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_validate(
    json: *mut text,
    check_unique_keys: bool,
    throw_error: bool,
) -> bool {
    pg_func!(json_validate);
    let mut lex = MaybeUninit::<JsonLexContext>::uninit();
    let mut uniqueSemAction: JsonSemAction = zeroed();
    /* uninitialized in the C; only read when check_unique_keys set it */
    let mut state: JsonUniqueParsingState = zeroed();
    let result: JsonParseErrorType;

    makeJsonLexContext(lex.as_mut_ptr(), json, check_unique_keys);

    if check_unique_keys {
        state.lex = lex.as_mut_ptr();
        state.stack = null_mut();
        state.id_counter = 0;
        state.unique = true;
        json_unique_check_init(&raw mut state.check);

        uniqueSemAction.semstate = (&raw mut state) as *mut c_void;
        uniqueSemAction.object_start = Some(json_unique_object_start);
        uniqueSemAction.object_field_start = Some(json_unique_object_field_start);
        uniqueSemAction.object_end = Some(json_unique_object_end);
    }

    result = pg_parse_json(
        lex.as_mut_ptr(),
        if check_unique_keys {
            &raw const uniqueSemAction
        } else {
            &raw const nullSemAction
        },
    );

    if result != JSON_SUCCESS {
        if throw_error {
            json_errsave_error(result, lex.as_mut_ptr(), null_mut());
        }

        return false; /* invalid json */
    }

    if check_unique_keys && !state.unique {
        if throw_error {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_JSON_OBJECT_KEY_VALUE),
                errmsg!("duplicate JSON object key value")
            );
        }

        return false; /* not unique keys */
    }

    if check_unique_keys {
        freeJsonLexContext(lex.as_mut_ptr());
    }

    true /* ok */
}

/*
 * SQL function json_typeof(json) -> text
 *
 * Returns the type of the outermost JSON value as TEXT.  Possible types are
 * "object", "array", "string", "number", "boolean", and "null".
 *
 * Performs a single call to json_lex() to get the first token of the supplied
 * value.  This initial token uniquely determines the value's type.  As our
 * input must already have been validated by json_in() or json_recv(), the
 * initial token should never be JSON_TOKEN_OBJECT_END, JSON_TOKEN_ARRAY_END,
 * JSON_TOKEN_COLON, JSON_TOKEN_COMMA, or JSON_TOKEN_END.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_typeof(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(json_typeof);
    let json: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let mut lex = MaybeUninit::<JsonLexContext>::uninit();
    let type_: *const c_char;
    let result: JsonParseErrorType;

    /* Lex exactly one token from the input and check its type. */
    makeJsonLexContext(lex.as_mut_ptr(), json, false);
    result = json_lex(lex.as_mut_ptr());
    if result != JSON_SUCCESS {
        json_errsave_error(result, lex.as_mut_ptr(), null_mut());
    }

    match (*lex.as_ptr()).token_type {
        JSON_TOKEN_OBJECT_START => {
            type_ = c"object".as_ptr();
        }
        JSON_TOKEN_ARRAY_START => {
            type_ = c"array".as_ptr();
        }
        JSON_TOKEN_STRING => {
            type_ = c"string".as_ptr();
        }
        JSON_TOKEN_NUMBER => {
            type_ = c"number".as_ptr();
        }
        JSON_TOKEN_TRUE | JSON_TOKEN_FALSE => {
            type_ = c"boolean".as_ptr();
        }
        JSON_TOKEN_NULL => {
            type_ = c"null".as_ptr();
        }
        _ => {
            /* the enum is passed to %d as an int */
            elog!(
                ERROR,
                "unexpected json token: %d",
                (*lex.as_ptr()).token_type as c_int
            );
        }
    }

    PointerGetDatum(cstring_to_text(type_))
}
