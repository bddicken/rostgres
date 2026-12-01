/*-------------------------------------------------------------------------
 *
 * rowtypes.rs
 *	  I/O and comparison functions for generic composite types.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/rowtypes.rs
 *
 * Ported from rowtypes.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_short, c_uchar, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{isspace, memcmp, memcpy};
use pg_sys::*;

pg_check_decl!(record_in(_));
pg_check_decl!(record_out(_));
pg_check_decl!(record_recv(_));
pg_check_decl!(record_send(_));
pg_check_decl!(record_eq(_));
pg_check_decl!(record_ne(_));
pg_check_decl!(record_lt(_));
pg_check_decl!(record_gt(_));
pg_check_decl!(record_le(_));
pg_check_decl!(record_ge(_));
pg_check_decl!(btrecordcmp(_));
pg_check_decl!(record_larger(_));
pg_check_decl!(record_smaller(_));
pg_check_decl!(record_image_eq(_));
pg_check_decl!(record_image_ne(_));
pg_check_decl!(record_image_lt(_));
pg_check_decl!(record_image_gt(_));
pg_check_decl!(record_image_le(_));
pg_check_decl!(record_image_ge(_));
pg_check_decl!(btrecordimagecmp(_));
pg_check_decl!(hash_record(_));
pg_check_decl!(hash_record_extended(_));

/*
 * structure to cache metadata needed for record I/O
 */
#[repr(C)]
struct ColumnIOData {
    column_type: Oid,
    typiofunc: Oid,
    typioparam: Oid,
    typisvarlena: bool,
    proc: FmgrInfo,
}

#[repr(C)]
struct RecordIOData {
    record_type: Oid,
    record_typmod: int32,
    ncolumns: c_int,
    columns: [ColumnIOData; 0], /* FLEXIBLE_ARRAY_MEMBER */
}

/*
 * structure to cache metadata needed for record comparison
 */
#[repr(C)]
struct ColumnCompareData {
    typentry: *mut TypeCacheEntry, /* has everything we need, actually */
}

#[repr(C)]
struct RecordCompareData {
    ncolumns: c_int, /* allocated length of columns[] */
    record1_type: Oid,
    record1_typmod: int32,
    record2_type: Oid,
    record2_typmod: int32,
    columns: [ColumnCompareData; 0], /* FLEXIBLE_ARRAY_MEMBER */
}

/* Address of my_extra->columns[i] in a RecordIOData. */
#[inline(always)]
unsafe fn io_column(my_extra: *mut RecordIOData, i: c_int) -> *mut ColumnIOData {
    (&raw mut (*my_extra).columns)
        .cast::<ColumnIOData>()
        .offset(i as isize)
}

/* Address of my_extra->columns[i] in a RecordCompareData. */
#[inline(always)]
unsafe fn cmp_column(my_extra: *mut RecordCompareData, i: c_int) -> *mut ColumnCompareData {
    (&raw mut (*my_extra).columns)
        .cast::<ColumnCompareData>()
        .offset(i as isize)
}

/* Address of fcinfo->args[n]. */
#[inline(always)]
unsafe fn fcinfo_arg(fcinfo: FunctionCallInfo, n: usize) -> *mut NullableDatum {
    (&raw mut (*fcinfo).args).cast::<NullableDatum>().add(n)
}

/*
 * record_in		- input routine for any composite type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn record_in(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(record_in);
    let string: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let tupType: Oid = PG_GETARG_OID(fcinfo, 1);
    let tupTypmod: int32 = PG_GETARG_INT32(fcinfo, 2);
    let escontext: *mut Node = (*fcinfo).context;
    let result: HeapTupleHeader;
    let tupdesc: TupleDesc;
    let tuple: HeapTuple;
    let mut my_extra: *mut RecordIOData;
    let mut needComma: bool = false;
    let ncolumns: c_int;
    let mut i: c_int;
    let mut ptr: *mut c_char;
    let values: *mut Datum;
    let nulls: *mut bool;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let buf: StringInfo = buf.as_mut_ptr();

    check_stack_depth(); /* recurses for record-type columns */

    /*
     * Give a friendly error message if we did not get enough info to identify
     * the target record type.  (lookup_rowtype_tupdesc would fail anyway, but
     * with a non-user-friendly message.)  In ordinary SQL usage, we'll get -1
     * for typmod, since composite types and RECORD have no type modifiers at
     * the SQL level, and thus must fail for RECORD.  However some callers can
     * supply a valid typmod, and then we can do something useful for RECORD.
     */
    if tupType == RECORDOID as Oid && tupTypmod < 0 {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("input of anonymous composite types is not implemented")
        );
    }

    /*
     * This comes from the composite type's pg_type.oid and stores system oids
     * in user tables, specifically DatumTupleFields. This oid must be
     * preserved by binary upgrades.
     */
    tupdesc = lookup_rowtype_tupdesc(tupType, tupTypmod);
    ncolumns = (*tupdesc).natts;

    /*
     * The C's "goto fail" is "break 'fail" here; the code after this block is
     * the C's "fail:" label.
     */
    'fail: {
        /*
         * We arrange to look up the needed I/O info just once per series of
         * calls, assuming the record type doesn't change underneath us.
         */
        my_extra = (*(*fcinfo).flinfo).fn_extra as *mut RecordIOData;
        if my_extra.is_null() || (*my_extra).ncolumns != ncolumns {
            (*(*fcinfo).flinfo).fn_extra = MemoryContextAlloc(
                (*(*fcinfo).flinfo).fn_mcxt,
                offset_of!(RecordIOData, columns)
                    .wrapping_add((ncolumns as Size).wrapping_mul(size_of::<ColumnIOData>())),
            );
            my_extra = (*(*fcinfo).flinfo).fn_extra as *mut RecordIOData;
            (*my_extra).record_type = InvalidOid;
            (*my_extra).record_typmod = 0;
        }

        if (*my_extra).record_type != tupType || (*my_extra).record_typmod != tupTypmod {
            MemSet(
                my_extra,
                0,
                offset_of!(RecordIOData, columns)
                    .wrapping_add((ncolumns as Size).wrapping_mul(size_of::<ColumnIOData>())),
            );
            (*my_extra).record_type = tupType;
            (*my_extra).record_typmod = tupTypmod;
            (*my_extra).ncolumns = ncolumns;
        }

        values = palloc_array::<Datum>(ncolumns as Size);
        nulls = palloc_array::<bool>(ncolumns as Size);

        /*
         * Scan the string.  We use "buf" to accumulate the de-quoted data for
         * each column, which is then fed to the appropriate input converter.
         */
        ptr = string;
        /* Allow leading whitespace */
        while *ptr != 0 && isspace(*ptr as c_uchar as c_int) != 0 {
            ptr = ptr.add(1);
        }
        let ch0: c_char = *ptr;
        ptr = ptr.add(1);
        if ch0 != b'(' as c_char {
            errsave!(
                escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed record literal: \"%s\"", string),
                errdetail!("Missing left parenthesis.")
            );
            break 'fail;
        }

        initStringInfo(buf);

        i = 0;
        while i < ncolumns {
            let att: Form_pg_attribute = TupleDescAttr(tupdesc, i);
            let column_info: *mut ColumnIOData = io_column(my_extra, i);
            let column_type: Oid = (*att).atttypid;
            let column_data: *mut c_char;

            /* Ignore dropped columns in datatype, but fill with nulls */
            if (*att).attisdropped {
                *values.offset(i as isize) = 0 as Datum;
                *nulls.offset(i as isize) = true;
                i += 1;
                continue;
            }

            if needComma {
                /* Skip comma that separates prior field from this one */
                if *ptr == b',' as c_char {
                    ptr = ptr.add(1);
                } else
                /* *ptr must be ')' */
                {
                    errsave!(
                        escontext,
                        errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                        errmsg!("malformed record literal: \"%s\"", string),
                        errdetail!("Too few columns.")
                    );
                    break 'fail;
                }
            }

            /* Check for null: completely empty input means null */
            if *ptr == b',' as c_char || *ptr == b')' as c_char {
                column_data = null_mut();
                *nulls.offset(i as isize) = true;
            } else {
                /* Extract string for this column */
                let mut inquote: bool = false;

                resetStringInfo(buf);
                while inquote || !(*ptr == b',' as c_char || *ptr == b')' as c_char) {
                    let ch: c_char = *ptr;
                    ptr = ptr.add(1);

                    if ch == b'\0' as c_char {
                        errsave!(
                            escontext,
                            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                            errmsg!("malformed record literal: \"%s\"", string),
                            errdetail!("Unexpected end of input.")
                        );
                        break 'fail;
                    }
                    if ch == b'\\' as c_char {
                        if *ptr == b'\0' as c_char {
                            errsave!(
                                escontext,
                                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                                errmsg!("malformed record literal: \"%s\"", string),
                                errdetail!("Unexpected end of input.")
                            );
                            break 'fail;
                        }
                        appendStringInfoChar(buf, *ptr);
                        ptr = ptr.add(1);
                    } else if ch == b'"' as c_char {
                        if !inquote {
                            inquote = true;
                        } else if *ptr == b'"' as c_char {
                            /* doubled quote within quote sequence */
                            appendStringInfoChar(buf, *ptr);
                            ptr = ptr.add(1);
                        } else {
                            inquote = false;
                        }
                    } else {
                        appendStringInfoChar(buf, ch);
                    }
                }

                column_data = (*buf).data;
                *nulls.offset(i as isize) = false;
            }

            /*
             * Convert the column value
             */
            if (*column_info).column_type != column_type {
                getTypeInputInfo(
                    column_type,
                    &raw mut (*column_info).typiofunc,
                    &raw mut (*column_info).typioparam,
                );
                fmgr_info_cxt(
                    (*column_info).typiofunc,
                    &raw mut (*column_info).proc,
                    (*(*fcinfo).flinfo).fn_mcxt,
                );
                (*column_info).column_type = column_type;
            }

            if !InputFunctionCallSafe(
                &raw mut (*column_info).proc,
                column_data,
                (*column_info).typioparam,
                (*att).atttypmod,
                escontext,
                values.offset(i as isize),
            ) {
                break 'fail;
            }

            /*
             * Prep for next column
             */
            needComma = true;
            i += 1;
        }

        let ch1: c_char = *ptr;
        ptr = ptr.add(1);
        if ch1 != b')' as c_char {
            errsave!(
                escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed record literal: \"%s\"", string),
                errdetail!("Too many columns.")
            );
            break 'fail;
        }
        /* Allow trailing whitespace */
        while *ptr != 0 && isspace(*ptr as c_uchar as c_int) != 0 {
            ptr = ptr.add(1);
        }
        if *ptr != 0 {
            errsave!(
                escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed record literal: \"%s\"", string),
                errdetail!("Junk after right parenthesis.")
            );
            break 'fail;
        }

        tuple = heap_form_tuple(tupdesc, values, nulls);

        /*
         * We cannot return tuple->t_data because heap_form_tuple allocates it as
         * part of a larger chunk, and our caller may expect to be able to pfree
         * our result.  So must copy the info into a new palloc chunk.
         */
        result = palloc((*tuple).t_len as Size) as HeapTupleHeader;
        memcpy(
            result as *mut c_void,
            (*tuple).t_data as *const c_void,
            (*tuple).t_len as usize,
        );

        heap_freetuple(tuple);
        pfree((*buf).data as *mut c_void);
        pfree(values as *mut c_void);
        pfree(nulls as *mut c_void);
        ReleaseTupleDesc(tupdesc);

        return HeapTupleHeaderGetDatum(result);
    }

    /* exit here once we've done lookup_rowtype_tupdesc */
    /* fail: */
    ReleaseTupleDesc(tupdesc);
    PG_RETURN_NULL!(fcinfo);
}

/*
 * record_out		- output routine for any composite type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn record_out(fcinfo: FunctionCallInfo) -> Datum {
    let rec: HeapTupleHeader = PG_GETARG_HEAPTUPLEHEADER(fcinfo, 0);
    let tupType: Oid;
    let tupTypmod: int32;
    let tupdesc: TupleDesc;
    let mut tuple = MaybeUninit::<HeapTupleData>::uninit();
    let tuple: *mut HeapTupleData = tuple.as_mut_ptr();
    let mut my_extra: *mut RecordIOData;
    let mut needComma: bool = false;
    let ncolumns: c_int;
    let mut i: c_int;
    let values: *mut Datum;
    let nulls: *mut bool;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let buf: StringInfo = buf.as_mut_ptr();

    check_stack_depth(); /* recurses for record-type columns */

    /* Extract type info from the tuple itself */
    tupType = HeapTupleHeaderGetTypeId(rec);
    tupTypmod = HeapTupleHeaderGetTypMod(rec);
    tupdesc = lookup_rowtype_tupdesc(tupType, tupTypmod);
    ncolumns = (*tupdesc).natts;

    /* Build a temporary HeapTuple control structure */
    (*tuple).t_len = HeapTupleHeaderGetDatumLength(rec);
    ItemPointerSetInvalid(&raw mut (*tuple).t_self);
    (*tuple).t_tableOid = InvalidOid;
    (*tuple).t_data = rec;

    /*
     * We arrange to look up the needed I/O info just once per series of
     * calls, assuming the record type doesn't change underneath us.
     */
    my_extra = (*(*fcinfo).flinfo).fn_extra as *mut RecordIOData;
    if my_extra.is_null() || (*my_extra).ncolumns != ncolumns {
        (*(*fcinfo).flinfo).fn_extra = MemoryContextAlloc(
            (*(*fcinfo).flinfo).fn_mcxt,
            offset_of!(RecordIOData, columns)
                .wrapping_add((ncolumns as Size).wrapping_mul(size_of::<ColumnIOData>())),
        );
        my_extra = (*(*fcinfo).flinfo).fn_extra as *mut RecordIOData;
        (*my_extra).record_type = InvalidOid;
        (*my_extra).record_typmod = 0;
    }

    if (*my_extra).record_type != tupType || (*my_extra).record_typmod != tupTypmod {
        MemSet(
            my_extra,
            0,
            offset_of!(RecordIOData, columns)
                .wrapping_add((ncolumns as Size).wrapping_mul(size_of::<ColumnIOData>())),
        );
        (*my_extra).record_type = tupType;
        (*my_extra).record_typmod = tupTypmod;
        (*my_extra).ncolumns = ncolumns;
    }

    values = palloc_array::<Datum>(ncolumns as Size);
    nulls = palloc_array::<bool>(ncolumns as Size);

    /* Break down the tuple into fields */
    heap_deform_tuple(tuple, tupdesc, values, nulls);

    /* And build the result string */
    initStringInfo(buf);

    appendStringInfoChar(buf, b'(' as c_char);

    i = 0;
    while i < ncolumns {
        let att: Form_pg_attribute = TupleDescAttr(tupdesc, i);
        let column_info: *mut ColumnIOData = io_column(my_extra, i);
        let column_type: Oid = (*att).atttypid;
        let attr: Datum;
        let value: *mut c_char;
        let mut tmp: *mut c_char;
        let mut nq: bool;

        /* Ignore dropped columns in datatype */
        if (*att).attisdropped {
            i += 1;
            continue;
        }

        if needComma {
            appendStringInfoChar(buf, b',' as c_char);
        }
        needComma = true;

        if *nulls.offset(i as isize) {
            /* emit nothing... */
            i += 1;
            continue;
        }

        /*
         * Convert the column value to text
         */
        if (*column_info).column_type != column_type {
            getTypeOutputInfo(
                column_type,
                &raw mut (*column_info).typiofunc,
                &raw mut (*column_info).typisvarlena,
            );
            fmgr_info_cxt(
                (*column_info).typiofunc,
                &raw mut (*column_info).proc,
                (*(*fcinfo).flinfo).fn_mcxt,
            );
            (*column_info).column_type = column_type;
        }

        attr = *values.offset(i as isize);
        value = OutputFunctionCall(&raw mut (*column_info).proc, attr);

        /* Detect whether we need double quotes for this value */
        nq = *value.add(0) == b'\0' as c_char; /* force quotes for empty string */
        tmp = value;
        while *tmp != 0 {
            let ch: c_char = *tmp;

            if ch == b'"' as c_char
                || ch == b'\\' as c_char
                || ch == b'(' as c_char
                || ch == b')' as c_char
                || ch == b',' as c_char
                || isspace(ch as c_uchar as c_int) != 0
            {
                nq = true;
                break;
            }
            tmp = tmp.add(1);
        }

        /* And emit the string */
        if nq {
            appendStringInfoCharMacro(buf, b'"' as c_char);
        }
        tmp = value;
        while *tmp != 0 {
            let ch: c_char = *tmp;

            if ch == b'"' as c_char || ch == b'\\' as c_char {
                appendStringInfoCharMacro(buf, ch);
            }
            appendStringInfoCharMacro(buf, ch);
            tmp = tmp.add(1);
        }
        if nq {
            appendStringInfoCharMacro(buf, b'"' as c_char);
        }
        i += 1;
    }

    appendStringInfoChar(buf, b')' as c_char);

    pfree(values as *mut c_void);
    pfree(nulls as *mut c_void);
    ReleaseTupleDesc(tupdesc);

    CStringGetDatum((*buf).data)
}

/*
 * record_recv		- binary input routine for any composite type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn record_recv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(record_recv);
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let tupType: Oid = PG_GETARG_OID(fcinfo, 1);
    let tupTypmod: int32 = PG_GETARG_INT32(fcinfo, 2);
    let result: HeapTupleHeader;
    let tupdesc: TupleDesc;
    let tuple: HeapTuple;
    let mut my_extra: *mut RecordIOData;
    let ncolumns: c_int;
    let usercols: c_int;
    let mut validcols: c_int;
    let mut i: c_int;
    let values: *mut Datum;
    let nulls: *mut bool;

    check_stack_depth(); /* recurses for record-type columns */

    /*
     * Give a friendly error message if we did not get enough info to identify
     * the target record type.  (lookup_rowtype_tupdesc would fail anyway, but
     * with a non-user-friendly message.)  In ordinary SQL usage, we'll get -1
     * for typmod, since composite types and RECORD have no type modifiers at
     * the SQL level, and thus must fail for RECORD.  However some callers can
     * supply a valid typmod, and then we can do something useful for RECORD.
     */
    if tupType == RECORDOID as Oid && tupTypmod < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("input of anonymous composite types is not implemented")
        );
    }

    tupdesc = lookup_rowtype_tupdesc(tupType, tupTypmod);
    ncolumns = (*tupdesc).natts;

    /*
     * We arrange to look up the needed I/O info just once per series of
     * calls, assuming the record type doesn't change underneath us.
     */
    my_extra = (*(*fcinfo).flinfo).fn_extra as *mut RecordIOData;
    if my_extra.is_null() || (*my_extra).ncolumns != ncolumns {
        (*(*fcinfo).flinfo).fn_extra = MemoryContextAlloc(
            (*(*fcinfo).flinfo).fn_mcxt,
            offset_of!(RecordIOData, columns)
                .wrapping_add((ncolumns as Size).wrapping_mul(size_of::<ColumnIOData>())),
        );
        my_extra = (*(*fcinfo).flinfo).fn_extra as *mut RecordIOData;
        (*my_extra).record_type = InvalidOid;
        (*my_extra).record_typmod = 0;
    }

    if (*my_extra).record_type != tupType || (*my_extra).record_typmod != tupTypmod {
        MemSet(
            my_extra,
            0,
            offset_of!(RecordIOData, columns)
                .wrapping_add((ncolumns as Size).wrapping_mul(size_of::<ColumnIOData>())),
        );
        (*my_extra).record_type = tupType;
        (*my_extra).record_typmod = tupTypmod;
        (*my_extra).ncolumns = ncolumns;
    }

    values = palloc_array::<Datum>(ncolumns as Size);
    nulls = palloc_array::<bool>(ncolumns as Size);

    /* Fetch number of columns user thinks it has */
    usercols = pq_getmsgint(buf, 4) as c_int;

    /* Need to scan to count nondeleted columns */
    validcols = 0;
    i = 0;
    while i < ncolumns {
        if !(*TupleDescAttr(tupdesc, i)).attisdropped {
            validcols += 1;
        }
        i += 1;
    }
    if usercols != validcols {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "wrong number of columns: %d, expected %d",
                usercols,
                validcols
            )
        );
    }

    /* Process each column */
    i = 0;
    while i < ncolumns {
        let att: Form_pg_attribute = TupleDescAttr(tupdesc, i);
        let column_info: *mut ColumnIOData = io_column(my_extra, i);
        let column_type: Oid = (*att).atttypid;
        let coltypoid: Oid;
        let itemlen: c_int;
        let mut item_buf = MaybeUninit::<StringInfoData>::uninit();
        let item_buf: StringInfo = item_buf.as_mut_ptr();
        let bufptr: StringInfo;

        /* Ignore dropped columns in datatype, but fill with nulls */
        if (*att).attisdropped {
            *values.offset(i as isize) = 0 as Datum;
            *nulls.offset(i as isize) = true;
            i += 1;
            continue;
        }

        /* Check column type recorded in the data */
        coltypoid = pq_getmsgint(buf, size_of::<Oid>() as c_int);

        /*
         * From a security standpoint, it doesn't matter whether the input's
         * column type matches what we expect: the column type's receive
         * function has to be robust enough to cope with invalid data.
         * However, from a user-friendliness standpoint, it's nicer to
         * complain about type mismatches than to throw "improper binary
         * format" errors.  But there's a problem: only built-in types have
         * OIDs that are stable enough to believe that a mismatch is a real
         * issue.  So complain only if both OIDs are in the built-in range.
         * Otherwise, carry on with the column type we "should" be getting.
         */
        if coltypoid != column_type
            && coltypoid < FirstGenbkiObjectId as Oid
            && column_type < FirstGenbkiObjectId as Oid
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "binary data has type %u (%s) instead of expected %u (%s) in record column %d",
                    coltypoid,
                    format_type_extended(coltypoid, -1, FORMAT_TYPE_ALLOW_INVALID as uint16),
                    column_type,
                    format_type_extended(column_type, -1, FORMAT_TYPE_ALLOW_INVALID as uint16),
                    i + 1
                )
            );
        }

        /* Get and check the item length */
        itemlen = pq_getmsgint(buf, 4) as c_int;
        if itemlen < -1 || itemlen > (*buf).len.wrapping_sub((*buf).cursor) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
                errmsg!("insufficient data left in message")
            );
        }

        if itemlen == -1 {
            /* -1 length means NULL */
            bufptr = null_mut();
            *nulls.offset(i as isize) = true;
        } else {
            let strbuff: *mut c_char;

            /*
             * Rather than copying data around, we just initialize a
             * StringInfo pointing to the correct portion of the message
             * buffer.
             */
            strbuff = (*buf).data.offset((*buf).cursor as isize);
            (*buf).cursor = (*buf).cursor.wrapping_add(itemlen);
            initReadOnlyStringInfo(item_buf, strbuff, itemlen);

            bufptr = item_buf;
            *nulls.offset(i as isize) = false;
        }

        /* Now call the column's receiveproc */
        if (*column_info).column_type != column_type {
            getTypeBinaryInputInfo(
                column_type,
                &raw mut (*column_info).typiofunc,
                &raw mut (*column_info).typioparam,
            );
            fmgr_info_cxt(
                (*column_info).typiofunc,
                &raw mut (*column_info).proc,
                (*(*fcinfo).flinfo).fn_mcxt,
            );
            (*column_info).column_type = column_type;
        }

        *values.offset(i as isize) = ReceiveFunctionCall(
            &raw mut (*column_info).proc,
            bufptr,
            (*column_info).typioparam,
            (*att).atttypmod,
        );

        if !bufptr.is_null() {
            /* Trouble if it didn't eat the whole buffer */
            if (*item_buf).cursor != itemlen {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
                    errmsg!("improper binary format in record column %d", i + 1)
                );
            }
        }
        i += 1;
    }

    tuple = heap_form_tuple(tupdesc, values, nulls);

    /*
     * We cannot return tuple->t_data because heap_form_tuple allocates it as
     * part of a larger chunk, and our caller may expect to be able to pfree
     * our result.  So must copy the info into a new palloc chunk.
     */
    result = palloc((*tuple).t_len as Size) as HeapTupleHeader;
    memcpy(
        result as *mut c_void,
        (*tuple).t_data as *const c_void,
        (*tuple).t_len as usize,
    );

    heap_freetuple(tuple);
    pfree(values as *mut c_void);
    pfree(nulls as *mut c_void);
    ReleaseTupleDesc(tupdesc);

    HeapTupleHeaderGetDatum(result)
}

/*
 * record_send		- binary output routine for any composite type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn record_send(fcinfo: FunctionCallInfo) -> Datum {
    let rec: HeapTupleHeader = PG_GETARG_HEAPTUPLEHEADER(fcinfo, 0);
    let tupType: Oid;
    let tupTypmod: int32;
    let tupdesc: TupleDesc;
    let mut tuple = MaybeUninit::<HeapTupleData>::uninit();
    let tuple: *mut HeapTupleData = tuple.as_mut_ptr();
    let mut my_extra: *mut RecordIOData;
    let ncolumns: c_int;
    let mut validcols: c_int;
    let mut i: c_int;
    let values: *mut Datum;
    let nulls: *mut bool;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let buf: StringInfo = buf.as_mut_ptr();

    check_stack_depth(); /* recurses for record-type columns */

    /* Extract type info from the tuple itself */
    tupType = HeapTupleHeaderGetTypeId(rec);
    tupTypmod = HeapTupleHeaderGetTypMod(rec);
    tupdesc = lookup_rowtype_tupdesc(tupType, tupTypmod);
    ncolumns = (*tupdesc).natts;

    /* Build a temporary HeapTuple control structure */
    (*tuple).t_len = HeapTupleHeaderGetDatumLength(rec);
    ItemPointerSetInvalid(&raw mut (*tuple).t_self);
    (*tuple).t_tableOid = InvalidOid;
    (*tuple).t_data = rec;

    /*
     * We arrange to look up the needed I/O info just once per series of
     * calls, assuming the record type doesn't change underneath us.
     */
    my_extra = (*(*fcinfo).flinfo).fn_extra as *mut RecordIOData;
    if my_extra.is_null() || (*my_extra).ncolumns != ncolumns {
        (*(*fcinfo).flinfo).fn_extra = MemoryContextAlloc(
            (*(*fcinfo).flinfo).fn_mcxt,
            offset_of!(RecordIOData, columns)
                .wrapping_add((ncolumns as Size).wrapping_mul(size_of::<ColumnIOData>())),
        );
        my_extra = (*(*fcinfo).flinfo).fn_extra as *mut RecordIOData;
        (*my_extra).record_type = InvalidOid;
        (*my_extra).record_typmod = 0;
    }

    if (*my_extra).record_type != tupType || (*my_extra).record_typmod != tupTypmod {
        MemSet(
            my_extra,
            0,
            offset_of!(RecordIOData, columns)
                .wrapping_add((ncolumns as Size).wrapping_mul(size_of::<ColumnIOData>())),
        );
        (*my_extra).record_type = tupType;
        (*my_extra).record_typmod = tupTypmod;
        (*my_extra).ncolumns = ncolumns;
    }

    values = palloc_array::<Datum>(ncolumns as Size);
    nulls = palloc_array::<bool>(ncolumns as Size);

    /* Break down the tuple into fields */
    heap_deform_tuple(tuple, tupdesc, values, nulls);

    /* And build the result string */
    pq_begintypsend(buf);

    /* Need to scan to count nondeleted columns */
    validcols = 0;
    i = 0;
    while i < ncolumns {
        if !(*TupleDescAttr(tupdesc, i)).attisdropped {
            validcols += 1;
        }
        i += 1;
    }
    pq_sendint32(buf, validcols as uint32);

    i = 0;
    while i < ncolumns {
        let att: Form_pg_attribute = TupleDescAttr(tupdesc, i);
        let column_info: *mut ColumnIOData = io_column(my_extra, i);
        let column_type: Oid = (*att).atttypid;
        let attr: Datum;
        let outputbytes: *mut bytea;

        /* Ignore dropped columns in datatype */
        if (*att).attisdropped {
            i += 1;
            continue;
        }

        pq_sendint32(buf, column_type);

        if *nulls.offset(i as isize) {
            /* emit -1 data length to signify a NULL */
            pq_sendint32(buf, -1i32 as uint32);
            i += 1;
            continue;
        }

        /*
         * Convert the column value to binary
         */
        if (*column_info).column_type != column_type {
            getTypeBinaryOutputInfo(
                column_type,
                &raw mut (*column_info).typiofunc,
                &raw mut (*column_info).typisvarlena,
            );
            fmgr_info_cxt(
                (*column_info).typiofunc,
                &raw mut (*column_info).proc,
                (*(*fcinfo).flinfo).fn_mcxt,
            );
            (*column_info).column_type = column_type;
        }

        attr = *values.offset(i as isize);
        outputbytes = SendFunctionCall(&raw mut (*column_info).proc, attr);
        pq_sendint32(
            buf,
            VARSIZE(outputbytes).wrapping_sub(VARHDRSZ as Size) as uint32,
        );
        pq_sendbytes(
            buf,
            VARDATA(outputbytes) as *const c_void,
            VARSIZE(outputbytes).wrapping_sub(VARHDRSZ as Size) as c_int,
        );
        i += 1;
    }

    pfree(values as *mut c_void);
    pfree(nulls as *mut c_void);
    ReleaseTupleDesc(tupdesc);

    PointerGetDatum(pq_endtypsend(buf))
}

/*
 * record_cmp()
 * Internal comparison function for records.
 *
 * Returns -1, 0 or 1
 *
 * Do not assume that the two inputs are exactly the same record type;
 * for instance we might be comparing an anonymous ROW() construct against a
 * named composite type.  We will compare as long as they have the same number
 * of non-dropped columns of the same types.
 */
unsafe fn record_cmp(fcinfo: FunctionCallInfo) -> c_int {
    pg_func!(record_cmp);
    let record1: HeapTupleHeader = PG_GETARG_HEAPTUPLEHEADER(fcinfo, 0);
    let record2: HeapTupleHeader = PG_GETARG_HEAPTUPLEHEADER(fcinfo, 1);
    let mut result: c_int = 0;
    let tupType1: Oid;
    let tupType2: Oid;
    let tupTypmod1: int32;
    let tupTypmod2: int32;
    let tupdesc1: TupleDesc;
    let tupdesc2: TupleDesc;
    let mut tuple1 = MaybeUninit::<HeapTupleData>::uninit();
    let tuple1: *mut HeapTupleData = tuple1.as_mut_ptr();
    let mut tuple2 = MaybeUninit::<HeapTupleData>::uninit();
    let tuple2: *mut HeapTupleData = tuple2.as_mut_ptr();
    let ncolumns1: c_int;
    let ncolumns2: c_int;
    let mut my_extra: *mut RecordCompareData;
    let ncols: c_int;
    let values1: *mut Datum;
    let values2: *mut Datum;
    let nulls1: *mut bool;
    let nulls2: *mut bool;
    let mut i1: c_int;
    let mut i2: c_int;
    let mut j: c_int;

    check_stack_depth(); /* recurses for record-type columns */

    /* Extract type info from the tuples */
    tupType1 = HeapTupleHeaderGetTypeId(record1);
    tupTypmod1 = HeapTupleHeaderGetTypMod(record1);
    tupdesc1 = lookup_rowtype_tupdesc(tupType1, tupTypmod1);
    ncolumns1 = (*tupdesc1).natts;
    tupType2 = HeapTupleHeaderGetTypeId(record2);
    tupTypmod2 = HeapTupleHeaderGetTypMod(record2);
    tupdesc2 = lookup_rowtype_tupdesc(tupType2, tupTypmod2);
    ncolumns2 = (*tupdesc2).natts;

    /* Build temporary HeapTuple control structures */
    (*tuple1).t_len = HeapTupleHeaderGetDatumLength(record1);
    ItemPointerSetInvalid(&raw mut (*tuple1).t_self);
    (*tuple1).t_tableOid = InvalidOid;
    (*tuple1).t_data = record1;
    (*tuple2).t_len = HeapTupleHeaderGetDatumLength(record2);
    ItemPointerSetInvalid(&raw mut (*tuple2).t_self);
    (*tuple2).t_tableOid = InvalidOid;
    (*tuple2).t_data = record2;

    /*
     * We arrange to look up the needed comparison info just once per series
     * of calls, assuming the record types don't change underneath us.
     */
    ncols = Max(ncolumns1, ncolumns2);
    my_extra = (*(*fcinfo).flinfo).fn_extra as *mut RecordCompareData;
    if my_extra.is_null() || (*my_extra).ncolumns < ncols {
        (*(*fcinfo).flinfo).fn_extra = MemoryContextAlloc(
            (*(*fcinfo).flinfo).fn_mcxt,
            offset_of!(RecordCompareData, columns)
                .wrapping_add((ncols as Size).wrapping_mul(size_of::<ColumnCompareData>())),
        );
        my_extra = (*(*fcinfo).flinfo).fn_extra as *mut RecordCompareData;
        (*my_extra).ncolumns = ncols;
        (*my_extra).record1_type = InvalidOid;
        (*my_extra).record1_typmod = 0;
        (*my_extra).record2_type = InvalidOid;
        (*my_extra).record2_typmod = 0;
    }

    if (*my_extra).record1_type != tupType1
        || (*my_extra).record1_typmod != tupTypmod1
        || (*my_extra).record2_type != tupType2
        || (*my_extra).record2_typmod != tupTypmod2
    {
        MemSet(
            cmp_column(my_extra, 0),
            0,
            (ncols as Size).wrapping_mul(size_of::<ColumnCompareData>()),
        );
        (*my_extra).record1_type = tupType1;
        (*my_extra).record1_typmod = tupTypmod1;
        (*my_extra).record2_type = tupType2;
        (*my_extra).record2_typmod = tupTypmod2;
    }

    /* Break down the tuples into fields */
    values1 = palloc((ncolumns1 as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
    nulls1 = palloc((ncolumns1 as Size).wrapping_mul(size_of::<bool>())) as *mut bool;
    heap_deform_tuple(tuple1, tupdesc1, values1, nulls1);
    values2 = palloc((ncolumns2 as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
    nulls2 = palloc((ncolumns2 as Size).wrapping_mul(size_of::<bool>())) as *mut bool;
    heap_deform_tuple(tuple2, tupdesc2, values2, nulls2);

    /*
     * Scan corresponding columns, allowing for dropped columns in different
     * places in the two rows.  i1 and i2 are physical column indexes, j is
     * the logical column index.
     */
    j = 0;
    i2 = j;
    i1 = i2;
    while i1 < ncolumns1 || i2 < ncolumns2 {
        let att1: Form_pg_attribute;
        let att2: Form_pg_attribute;
        let mut typentry: *mut TypeCacheEntry;
        let mut collation: Oid;

        /*
         * Skip dropped columns
         */
        if i1 < ncolumns1 && (*TupleDescAttr(tupdesc1, i1)).attisdropped {
            i1 += 1;
            continue;
        }
        if i2 < ncolumns2 && (*TupleDescAttr(tupdesc2, i2)).attisdropped {
            i2 += 1;
            continue;
        }
        if i1 >= ncolumns1 || i2 >= ncolumns2 {
            break; /* we'll deal with mismatch below loop */
        }

        att1 = TupleDescAttr(tupdesc1, i1);
        att2 = TupleDescAttr(tupdesc2, i2);

        /*
         * Have two matching columns, they must be same type
         */
        if (*att1).atttypid != (*att2).atttypid {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "cannot compare dissimilar column types %s and %s at record column %d",
                    format_type_be((*att1).atttypid),
                    format_type_be((*att2).atttypid),
                    j + 1
                )
            );
        }

        /*
         * If they're not same collation, we don't complain here, but the
         * comparison function might.
         */
        collation = (*att1).attcollation;
        if collation != (*att2).attcollation {
            collation = InvalidOid;
        }

        /*
         * Lookup the comparison function if not done already
         */
        typentry = (*cmp_column(my_extra, j)).typentry;
        if typentry.is_null() || (*typentry).type_id != (*att1).atttypid {
            typentry = lookup_type_cache((*att1).atttypid, TYPECACHE_CMP_PROC_FINFO);
            if !OidIsValid((*typentry).cmp_proc_finfo.fn_oid) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_FUNCTION),
                    errmsg!(
                        "could not identify a comparison function for type %s",
                        format_type_be((*typentry).type_id)
                    )
                );
            }
            (*cmp_column(my_extra, j)).typentry = typentry;
        }

        /*
         * We consider two NULLs equal; NULL > not-NULL.
         */
        if !*nulls1.offset(i1 as isize) || !*nulls2.offset(i2 as isize) {
            LOCAL_FCINFO!(locfcinfo, 2);
            let cmpresult: int32;

            if *nulls1.offset(i1 as isize) {
                /* arg1 is greater than arg2 */
                result = 1;
                break;
            }
            if *nulls2.offset(i2 as isize) {
                /* arg1 is less than arg2 */
                result = -1;
                break;
            }

            /* Compare the pair of elements */
            InitFunctionCallInfoData(
                locfcinfo,
                &raw mut (*typentry).cmp_proc_finfo,
                2 as c_short,
                collation,
                null_mut(),
                null_mut(),
            );
            (*fcinfo_arg(locfcinfo, 0)).value = *values1.offset(i1 as isize);
            (*fcinfo_arg(locfcinfo, 0)).isnull = false;
            (*fcinfo_arg(locfcinfo, 1)).value = *values2.offset(i2 as isize);
            (*fcinfo_arg(locfcinfo, 1)).isnull = false;
            cmpresult = DatumGetInt32(FunctionCallInvoke(locfcinfo));

            /* We don't expect comparison support functions to return null */
            Assert!(!(*locfcinfo).isnull);

            if cmpresult < 0 {
                /* arg1 is less than arg2 */
                result = -1;
                break;
            } else if cmpresult > 0 {
                /* arg1 is greater than arg2 */
                result = 1;
                break;
            }
        }

        /* equal, so continue to next column */
        i1 += 1;
        i2 += 1;
        j += 1;
    }

    /*
     * If we didn't break out of the loop early, check for column count
     * mismatch.  (We do not report such mismatch if we found unequal column
     * values; is that a feature or a bug?)
     */
    if result == 0 {
        if i1 != ncolumns1 || i2 != ncolumns2 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!("cannot compare record types with different numbers of columns")
            );
        }
    }

    pfree(values1 as *mut c_void);
    pfree(nulls1 as *mut c_void);
    pfree(values2 as *mut c_void);
    pfree(nulls2 as *mut c_void);
    ReleaseTupleDesc(tupdesc1);
    ReleaseTupleDesc(tupdesc2);

    /* Avoid leaking memory when handed toasted input. */
    PG_FREE_IF_COPY(fcinfo, record1, 0);
    PG_FREE_IF_COPY(fcinfo, record2, 1);

    result
}

/*
 * record_eq :
 *		  compares two records for equality
 * result :
 *		  returns true if the records are equal, false otherwise.
 *
 * Note: we do not use record_cmp here, since equality may be meaningful in
 * datatypes that don't have a total ordering (and hence no btree support).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn record_eq(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(record_eq);
    let record1: HeapTupleHeader = PG_GETARG_HEAPTUPLEHEADER(fcinfo, 0);
    let record2: HeapTupleHeader = PG_GETARG_HEAPTUPLEHEADER(fcinfo, 1);
    let mut result: bool = true;
    let tupType1: Oid;
    let tupType2: Oid;
    let tupTypmod1: int32;
    let tupTypmod2: int32;
    let tupdesc1: TupleDesc;
    let tupdesc2: TupleDesc;
    let mut tuple1 = MaybeUninit::<HeapTupleData>::uninit();
    let tuple1: *mut HeapTupleData = tuple1.as_mut_ptr();
    let mut tuple2 = MaybeUninit::<HeapTupleData>::uninit();
    let tuple2: *mut HeapTupleData = tuple2.as_mut_ptr();
    let ncolumns1: c_int;
    let ncolumns2: c_int;
    let mut my_extra: *mut RecordCompareData;
    let ncols: c_int;
    let values1: *mut Datum;
    let values2: *mut Datum;
    let nulls1: *mut bool;
    let nulls2: *mut bool;
    let mut i1: c_int;
    let mut i2: c_int;
    let mut j: c_int;

    check_stack_depth(); /* recurses for record-type columns */

    /* Extract type info from the tuples */
    tupType1 = HeapTupleHeaderGetTypeId(record1);
    tupTypmod1 = HeapTupleHeaderGetTypMod(record1);
    tupdesc1 = lookup_rowtype_tupdesc(tupType1, tupTypmod1);
    ncolumns1 = (*tupdesc1).natts;
    tupType2 = HeapTupleHeaderGetTypeId(record2);
    tupTypmod2 = HeapTupleHeaderGetTypMod(record2);
    tupdesc2 = lookup_rowtype_tupdesc(tupType2, tupTypmod2);
    ncolumns2 = (*tupdesc2).natts;

    /* Build temporary HeapTuple control structures */
    (*tuple1).t_len = HeapTupleHeaderGetDatumLength(record1);
    ItemPointerSetInvalid(&raw mut (*tuple1).t_self);
    (*tuple1).t_tableOid = InvalidOid;
    (*tuple1).t_data = record1;
    (*tuple2).t_len = HeapTupleHeaderGetDatumLength(record2);
    ItemPointerSetInvalid(&raw mut (*tuple2).t_self);
    (*tuple2).t_tableOid = InvalidOid;
    (*tuple2).t_data = record2;

    /*
     * We arrange to look up the needed comparison info just once per series
     * of calls, assuming the record types don't change underneath us.
     */
    ncols = Max(ncolumns1, ncolumns2);
    my_extra = (*(*fcinfo).flinfo).fn_extra as *mut RecordCompareData;
    if my_extra.is_null() || (*my_extra).ncolumns < ncols {
        (*(*fcinfo).flinfo).fn_extra = MemoryContextAlloc(
            (*(*fcinfo).flinfo).fn_mcxt,
            offset_of!(RecordCompareData, columns)
                .wrapping_add((ncols as Size).wrapping_mul(size_of::<ColumnCompareData>())),
        );
        my_extra = (*(*fcinfo).flinfo).fn_extra as *mut RecordCompareData;
        (*my_extra).ncolumns = ncols;
        (*my_extra).record1_type = InvalidOid;
        (*my_extra).record1_typmod = 0;
        (*my_extra).record2_type = InvalidOid;
        (*my_extra).record2_typmod = 0;
    }

    if (*my_extra).record1_type != tupType1
        || (*my_extra).record1_typmod != tupTypmod1
        || (*my_extra).record2_type != tupType2
        || (*my_extra).record2_typmod != tupTypmod2
    {
        MemSet(
            cmp_column(my_extra, 0),
            0,
            (ncols as Size).wrapping_mul(size_of::<ColumnCompareData>()),
        );
        (*my_extra).record1_type = tupType1;
        (*my_extra).record1_typmod = tupTypmod1;
        (*my_extra).record2_type = tupType2;
        (*my_extra).record2_typmod = tupTypmod2;
    }

    /* Break down the tuples into fields */
    values1 = palloc((ncolumns1 as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
    nulls1 = palloc((ncolumns1 as Size).wrapping_mul(size_of::<bool>())) as *mut bool;
    heap_deform_tuple(tuple1, tupdesc1, values1, nulls1);
    values2 = palloc((ncolumns2 as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
    nulls2 = palloc((ncolumns2 as Size).wrapping_mul(size_of::<bool>())) as *mut bool;
    heap_deform_tuple(tuple2, tupdesc2, values2, nulls2);

    /*
     * Scan corresponding columns, allowing for dropped columns in different
     * places in the two rows.  i1 and i2 are physical column indexes, j is
     * the logical column index.
     */
    j = 0;
    i2 = j;
    i1 = i2;
    while i1 < ncolumns1 || i2 < ncolumns2 {
        LOCAL_FCINFO!(locfcinfo, 2);
        let att1: Form_pg_attribute;
        let att2: Form_pg_attribute;
        let mut typentry: *mut TypeCacheEntry;
        let mut collation: Oid;
        let oprresult: bool;

        /*
         * Skip dropped columns
         */
        if i1 < ncolumns1 && (*TupleDescAttr(tupdesc1, i1)).attisdropped {
            i1 += 1;
            continue;
        }
        if i2 < ncolumns2 && (*TupleDescAttr(tupdesc2, i2)).attisdropped {
            i2 += 1;
            continue;
        }
        if i1 >= ncolumns1 || i2 >= ncolumns2 {
            break; /* we'll deal with mismatch below loop */
        }

        att1 = TupleDescAttr(tupdesc1, i1);
        att2 = TupleDescAttr(tupdesc2, i2);

        /*
         * Have two matching columns, they must be same type
         */
        if (*att1).atttypid != (*att2).atttypid {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "cannot compare dissimilar column types %s and %s at record column %d",
                    format_type_be((*att1).atttypid),
                    format_type_be((*att2).atttypid),
                    j + 1
                )
            );
        }

        /*
         * If they're not same collation, we don't complain here, but the
         * equality function might.
         */
        collation = (*att1).attcollation;
        if collation != (*att2).attcollation {
            collation = InvalidOid;
        }

        /*
         * Lookup the equality function if not done already
         */
        typentry = (*cmp_column(my_extra, j)).typentry;
        if typentry.is_null() || (*typentry).type_id != (*att1).atttypid {
            typentry = lookup_type_cache((*att1).atttypid, TYPECACHE_EQ_OPR_FINFO);
            if !OidIsValid((*typentry).eq_opr_finfo.fn_oid) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_FUNCTION),
                    errmsg!(
                        "could not identify an equality operator for type %s",
                        format_type_be((*typentry).type_id)
                    )
                );
            }
            (*cmp_column(my_extra, j)).typentry = typentry;
        }

        /*
         * We consider two NULLs equal; NULL > not-NULL.
         */
        if !*nulls1.offset(i1 as isize) || !*nulls2.offset(i2 as isize) {
            if *nulls1.offset(i1 as isize) || *nulls2.offset(i2 as isize) {
                result = false;
                break;
            }

            /* Compare the pair of elements */
            InitFunctionCallInfoData(
                locfcinfo,
                &raw mut (*typentry).eq_opr_finfo,
                2 as c_short,
                collation,
                null_mut(),
                null_mut(),
            );
            (*fcinfo_arg(locfcinfo, 0)).value = *values1.offset(i1 as isize);
            (*fcinfo_arg(locfcinfo, 0)).isnull = false;
            (*fcinfo_arg(locfcinfo, 1)).value = *values2.offset(i2 as isize);
            (*fcinfo_arg(locfcinfo, 1)).isnull = false;
            oprresult = DatumGetBool(FunctionCallInvoke(locfcinfo));
            if (*locfcinfo).isnull || !oprresult {
                result = false;
                break;
            }
        }

        /* equal, so continue to next column */
        i1 += 1;
        i2 += 1;
        j += 1;
    }

    /*
     * If we didn't break out of the loop early, check for column count
     * mismatch.  (We do not report such mismatch if we found unequal column
     * values; is that a feature or a bug?)
     */
    if result {
        if i1 != ncolumns1 || i2 != ncolumns2 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!("cannot compare record types with different numbers of columns")
            );
        }
    }

    pfree(values1 as *mut c_void);
    pfree(nulls1 as *mut c_void);
    pfree(values2 as *mut c_void);
    pfree(nulls2 as *mut c_void);
    ReleaseTupleDesc(tupdesc1);
    ReleaseTupleDesc(tupdesc2);

    /* Avoid leaking memory when handed toasted input. */
    PG_FREE_IF_COPY(fcinfo, record1, 0);
    PG_FREE_IF_COPY(fcinfo, record2, 1);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn record_ne(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(!DatumGetBool(record_eq(fcinfo)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn record_lt(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(record_cmp(fcinfo) < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn record_gt(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(record_cmp(fcinfo) > 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn record_le(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(record_cmp(fcinfo) <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn record_ge(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(record_cmp(fcinfo) >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btrecordcmp(fcinfo: FunctionCallInfo) -> Datum {
    Int32GetDatum(record_cmp(fcinfo))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn record_larger(fcinfo: FunctionCallInfo) -> Datum {
    if record_cmp(fcinfo) > 0 {
        PG_GETARG_DATUM(fcinfo, 0)
    } else {
        PG_GETARG_DATUM(fcinfo, 1)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn record_smaller(fcinfo: FunctionCallInfo) -> Datum {
    if record_cmp(fcinfo) < 0 {
        PG_GETARG_DATUM(fcinfo, 0)
    } else {
        PG_GETARG_DATUM(fcinfo, 1)
    }
}

/*
 * record_image_cmp :
 * Internal byte-oriented comparison function for records.
 *
 * Returns -1, 0 or 1
 *
 * Note: The normal concepts of "equality" do not apply here; different
 * representation of values considered to be equal are not considered to be
 * identical.  As an example, for the citext type 'A' and 'a' are equal, but
 * they are not identical.
 */
unsafe fn record_image_cmp(fcinfo: FunctionCallInfo) -> c_int {
    pg_func!(record_image_cmp);
    let record1: HeapTupleHeader = PG_GETARG_HEAPTUPLEHEADER(fcinfo, 0);
    let record2: HeapTupleHeader = PG_GETARG_HEAPTUPLEHEADER(fcinfo, 1);
    let mut result: c_int = 0;
    let tupType1: Oid;
    let tupType2: Oid;
    let tupTypmod1: int32;
    let tupTypmod2: int32;
    let tupdesc1: TupleDesc;
    let tupdesc2: TupleDesc;
    let mut tuple1 = MaybeUninit::<HeapTupleData>::uninit();
    let tuple1: *mut HeapTupleData = tuple1.as_mut_ptr();
    let mut tuple2 = MaybeUninit::<HeapTupleData>::uninit();
    let tuple2: *mut HeapTupleData = tuple2.as_mut_ptr();
    let ncolumns1: c_int;
    let ncolumns2: c_int;
    let mut my_extra: *mut RecordCompareData;
    let ncols: c_int;
    let values1: *mut Datum;
    let values2: *mut Datum;
    let nulls1: *mut bool;
    let nulls2: *mut bool;
    let mut i1: c_int;
    let mut i2: c_int;
    let mut j: c_int;

    /* Extract type info from the tuples */
    tupType1 = HeapTupleHeaderGetTypeId(record1);
    tupTypmod1 = HeapTupleHeaderGetTypMod(record1);
    tupdesc1 = lookup_rowtype_tupdesc(tupType1, tupTypmod1);
    ncolumns1 = (*tupdesc1).natts;
    tupType2 = HeapTupleHeaderGetTypeId(record2);
    tupTypmod2 = HeapTupleHeaderGetTypMod(record2);
    tupdesc2 = lookup_rowtype_tupdesc(tupType2, tupTypmod2);
    ncolumns2 = (*tupdesc2).natts;

    /* Build temporary HeapTuple control structures */
    (*tuple1).t_len = HeapTupleHeaderGetDatumLength(record1);
    ItemPointerSetInvalid(&raw mut (*tuple1).t_self);
    (*tuple1).t_tableOid = InvalidOid;
    (*tuple1).t_data = record1;
    (*tuple2).t_len = HeapTupleHeaderGetDatumLength(record2);
    ItemPointerSetInvalid(&raw mut (*tuple2).t_self);
    (*tuple2).t_tableOid = InvalidOid;
    (*tuple2).t_data = record2;

    /*
     * We arrange to look up the needed comparison info just once per series
     * of calls, assuming the record types don't change underneath us.
     */
    ncols = Max(ncolumns1, ncolumns2);
    my_extra = (*(*fcinfo).flinfo).fn_extra as *mut RecordCompareData;
    if my_extra.is_null() || (*my_extra).ncolumns < ncols {
        (*(*fcinfo).flinfo).fn_extra = MemoryContextAlloc(
            (*(*fcinfo).flinfo).fn_mcxt,
            offset_of!(RecordCompareData, columns)
                .wrapping_add((ncols as Size).wrapping_mul(size_of::<ColumnCompareData>())),
        );
        my_extra = (*(*fcinfo).flinfo).fn_extra as *mut RecordCompareData;
        (*my_extra).ncolumns = ncols;
        (*my_extra).record1_type = InvalidOid;
        (*my_extra).record1_typmod = 0;
        (*my_extra).record2_type = InvalidOid;
        (*my_extra).record2_typmod = 0;
    }

    if (*my_extra).record1_type != tupType1
        || (*my_extra).record1_typmod != tupTypmod1
        || (*my_extra).record2_type != tupType2
        || (*my_extra).record2_typmod != tupTypmod2
    {
        MemSet(
            cmp_column(my_extra, 0),
            0,
            (ncols as Size).wrapping_mul(size_of::<ColumnCompareData>()),
        );
        (*my_extra).record1_type = tupType1;
        (*my_extra).record1_typmod = tupTypmod1;
        (*my_extra).record2_type = tupType2;
        (*my_extra).record2_typmod = tupTypmod2;
    }

    /* Break down the tuples into fields */
    values1 = palloc((ncolumns1 as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
    nulls1 = palloc((ncolumns1 as Size).wrapping_mul(size_of::<bool>())) as *mut bool;
    heap_deform_tuple(tuple1, tupdesc1, values1, nulls1);
    values2 = palloc((ncolumns2 as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
    nulls2 = palloc((ncolumns2 as Size).wrapping_mul(size_of::<bool>())) as *mut bool;
    heap_deform_tuple(tuple2, tupdesc2, values2, nulls2);

    /*
     * Scan corresponding columns, allowing for dropped columns in different
     * places in the two rows.  i1 and i2 are physical column indexes, j is
     * the logical column index.
     */
    j = 0;
    i2 = j;
    i1 = i2;
    while i1 < ncolumns1 || i2 < ncolumns2 {
        let att1: Form_pg_attribute;
        let att2: Form_pg_attribute;

        /*
         * Skip dropped columns
         */
        if i1 < ncolumns1 && (*TupleDescAttr(tupdesc1, i1)).attisdropped {
            i1 += 1;
            continue;
        }
        if i2 < ncolumns2 && (*TupleDescAttr(tupdesc2, i2)).attisdropped {
            i2 += 1;
            continue;
        }
        if i1 >= ncolumns1 || i2 >= ncolumns2 {
            break; /* we'll deal with mismatch below loop */
        }

        att1 = TupleDescAttr(tupdesc1, i1);
        att2 = TupleDescAttr(tupdesc2, i2);

        /*
         * Have two matching columns, they must be same type
         */
        if (*att1).atttypid != (*att2).atttypid {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "cannot compare dissimilar column types %s and %s at record column %d",
                    format_type_be((*att1).atttypid),
                    format_type_be((*att2).atttypid),
                    j + 1
                )
            );
        }

        /*
         * The same type should have the same length (or both should be
         * variable).
         */
        Assert!((*att1).attlen == (*att2).attlen);

        /*
         * We consider two NULLs equal; NULL > not-NULL.
         */
        if !*nulls1.offset(i1 as isize) || !*nulls2.offset(i2 as isize) {
            let mut cmpresult: c_int = 0;

            if *nulls1.offset(i1 as isize) {
                /* arg1 is greater than arg2 */
                result = 1;
                break;
            }
            if *nulls2.offset(i2 as isize) {
                /* arg1 is less than arg2 */
                result = -1;
                break;
            }

            /* Compare the pair of elements */
            if (*att1).attbyval {
                if *values1.offset(i1 as isize) != *values2.offset(i2 as isize) {
                    cmpresult = if *values1.offset(i1 as isize) < *values2.offset(i2 as isize) {
                        -1
                    } else {
                        1
                    };
                }
            } else if (*att1).attlen > 0 {
                cmpresult = memcmp(
                    DatumGetPointer(*values1.offset(i1 as isize)) as *const c_void,
                    DatumGetPointer(*values2.offset(i2 as isize)) as *const c_void,
                    (*att1).attlen as usize,
                );
            } else if (*att1).attlen == -1 {
                let len1: Size;
                let len2: Size;
                let arg1val: *mut varlena;
                let arg2val: *mut varlena;

                len1 = toast_raw_datum_size(*values1.offset(i1 as isize));
                len2 = toast_raw_datum_size(*values2.offset(i2 as isize));
                arg1val = PG_DETOAST_DATUM_PACKED(*values1.offset(i1 as isize));
                arg2val = PG_DETOAST_DATUM_PACKED(*values2.offset(i2 as isize));

                cmpresult = memcmp(
                    VARDATA_ANY(arg1val) as *const c_void,
                    VARDATA_ANY(arg2val) as *const c_void,
                    Min(len1, len2).wrapping_sub(VARHDRSZ as Size),
                );
                if (cmpresult == 0) && (len1 != len2) {
                    cmpresult = if len1 < len2 { -1 } else { 1 };
                }

                if arg1val as Pointer != DatumGetPointer(*values1.offset(i1 as isize)) {
                    pfree(arg1val as *mut c_void);
                }
                if arg2val as Pointer != DatumGetPointer(*values2.offset(i2 as isize)) {
                    pfree(arg2val as *mut c_void);
                }
            } else {
                elog!(ERROR, "unexpected attlen: %d", (*att1).attlen as c_int);
            }

            if cmpresult < 0 {
                /* arg1 is less than arg2 */
                result = -1;
                break;
            } else if cmpresult > 0 {
                /* arg1 is greater than arg2 */
                result = 1;
                break;
            }
        }

        /* equal, so continue to next column */
        i1 += 1;
        i2 += 1;
        j += 1;
    }

    /*
     * If we didn't break out of the loop early, check for column count
     * mismatch.  (We do not report such mismatch if we found unequal column
     * values; is that a feature or a bug?)
     */
    if result == 0 {
        if i1 != ncolumns1 || i2 != ncolumns2 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!("cannot compare record types with different numbers of columns")
            );
        }
    }

    pfree(values1 as *mut c_void);
    pfree(nulls1 as *mut c_void);
    pfree(values2 as *mut c_void);
    pfree(nulls2 as *mut c_void);
    ReleaseTupleDesc(tupdesc1);
    ReleaseTupleDesc(tupdesc2);

    /* Avoid leaking memory when handed toasted input. */
    PG_FREE_IF_COPY(fcinfo, record1, 0);
    PG_FREE_IF_COPY(fcinfo, record2, 1);

    result
}

/*
 * record_image_eq :
 *		  compares two records for identical contents, based on byte images
 * result :
 *		  returns true if the records are identical, false otherwise.
 *
 * Note: we do not use record_image_cmp here, since we can avoid
 * de-toasting for unequal lengths this way.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn record_image_eq(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(record_image_eq);
    let record1: HeapTupleHeader = PG_GETARG_HEAPTUPLEHEADER(fcinfo, 0);
    let record2: HeapTupleHeader = PG_GETARG_HEAPTUPLEHEADER(fcinfo, 1);
    let mut result: bool = true;
    let tupType1: Oid;
    let tupType2: Oid;
    let tupTypmod1: int32;
    let tupTypmod2: int32;
    let tupdesc1: TupleDesc;
    let tupdesc2: TupleDesc;
    let mut tuple1 = MaybeUninit::<HeapTupleData>::uninit();
    let tuple1: *mut HeapTupleData = tuple1.as_mut_ptr();
    let mut tuple2 = MaybeUninit::<HeapTupleData>::uninit();
    let tuple2: *mut HeapTupleData = tuple2.as_mut_ptr();
    let ncolumns1: c_int;
    let ncolumns2: c_int;
    let mut my_extra: *mut RecordCompareData;
    let ncols: c_int;
    let values1: *mut Datum;
    let values2: *mut Datum;
    let nulls1: *mut bool;
    let nulls2: *mut bool;
    let mut i1: c_int;
    let mut i2: c_int;
    let mut j: c_int;

    /* Extract type info from the tuples */
    tupType1 = HeapTupleHeaderGetTypeId(record1);
    tupTypmod1 = HeapTupleHeaderGetTypMod(record1);
    tupdesc1 = lookup_rowtype_tupdesc(tupType1, tupTypmod1);
    ncolumns1 = (*tupdesc1).natts;
    tupType2 = HeapTupleHeaderGetTypeId(record2);
    tupTypmod2 = HeapTupleHeaderGetTypMod(record2);
    tupdesc2 = lookup_rowtype_tupdesc(tupType2, tupTypmod2);
    ncolumns2 = (*tupdesc2).natts;

    /* Build temporary HeapTuple control structures */
    (*tuple1).t_len = HeapTupleHeaderGetDatumLength(record1);
    ItemPointerSetInvalid(&raw mut (*tuple1).t_self);
    (*tuple1).t_tableOid = InvalidOid;
    (*tuple1).t_data = record1;
    (*tuple2).t_len = HeapTupleHeaderGetDatumLength(record2);
    ItemPointerSetInvalid(&raw mut (*tuple2).t_self);
    (*tuple2).t_tableOid = InvalidOid;
    (*tuple2).t_data = record2;

    /*
     * We arrange to look up the needed comparison info just once per series
     * of calls, assuming the record types don't change underneath us.
     */
    ncols = Max(ncolumns1, ncolumns2);
    my_extra = (*(*fcinfo).flinfo).fn_extra as *mut RecordCompareData;
    if my_extra.is_null() || (*my_extra).ncolumns < ncols {
        (*(*fcinfo).flinfo).fn_extra = MemoryContextAlloc(
            (*(*fcinfo).flinfo).fn_mcxt,
            offset_of!(RecordCompareData, columns)
                .wrapping_add((ncols as Size).wrapping_mul(size_of::<ColumnCompareData>())),
        );
        my_extra = (*(*fcinfo).flinfo).fn_extra as *mut RecordCompareData;
        (*my_extra).ncolumns = ncols;
        (*my_extra).record1_type = InvalidOid;
        (*my_extra).record1_typmod = 0;
        (*my_extra).record2_type = InvalidOid;
        (*my_extra).record2_typmod = 0;
    }

    if (*my_extra).record1_type != tupType1
        || (*my_extra).record1_typmod != tupTypmod1
        || (*my_extra).record2_type != tupType2
        || (*my_extra).record2_typmod != tupTypmod2
    {
        MemSet(
            cmp_column(my_extra, 0),
            0,
            (ncols as Size).wrapping_mul(size_of::<ColumnCompareData>()),
        );
        (*my_extra).record1_type = tupType1;
        (*my_extra).record1_typmod = tupTypmod1;
        (*my_extra).record2_type = tupType2;
        (*my_extra).record2_typmod = tupTypmod2;
    }

    /* Break down the tuples into fields */
    values1 = palloc((ncolumns1 as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
    nulls1 = palloc((ncolumns1 as Size).wrapping_mul(size_of::<bool>())) as *mut bool;
    heap_deform_tuple(tuple1, tupdesc1, values1, nulls1);
    values2 = palloc((ncolumns2 as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
    nulls2 = palloc((ncolumns2 as Size).wrapping_mul(size_of::<bool>())) as *mut bool;
    heap_deform_tuple(tuple2, tupdesc2, values2, nulls2);

    /*
     * Scan corresponding columns, allowing for dropped columns in different
     * places in the two rows.  i1 and i2 are physical column indexes, j is
     * the logical column index.
     */
    j = 0;
    i2 = j;
    i1 = i2;
    while i1 < ncolumns1 || i2 < ncolumns2 {
        let att1: Form_pg_attribute;
        let att2: Form_pg_attribute;

        /*
         * Skip dropped columns
         */
        if i1 < ncolumns1 && (*TupleDescAttr(tupdesc1, i1)).attisdropped {
            i1 += 1;
            continue;
        }
        if i2 < ncolumns2 && (*TupleDescAttr(tupdesc2, i2)).attisdropped {
            i2 += 1;
            continue;
        }
        if i1 >= ncolumns1 || i2 >= ncolumns2 {
            break; /* we'll deal with mismatch below loop */
        }

        att1 = TupleDescAttr(tupdesc1, i1);
        att2 = TupleDescAttr(tupdesc2, i2);

        /*
         * Have two matching columns, they must be same type
         */
        if (*att1).atttypid != (*att2).atttypid {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "cannot compare dissimilar column types %s and %s at record column %d",
                    format_type_be((*att1).atttypid),
                    format_type_be((*att2).atttypid),
                    j + 1
                )
            );
        }

        /*
         * We consider two NULLs equal; NULL > not-NULL.
         */
        if !*nulls1.offset(i1 as isize) || !*nulls2.offset(i2 as isize) {
            if *nulls1.offset(i1 as isize) || *nulls2.offset(i2 as isize) {
                result = false;
                break;
            }

            /* Compare the pair of elements */
            result = datum_image_eq(
                *values1.offset(i1 as isize),
                *values2.offset(i2 as isize),
                (*att1).attbyval,
                (*att2).attlen as c_int,
            );
            if !result {
                break;
            }
        }

        /* equal, so continue to next column */
        i1 += 1;
        i2 += 1;
        j += 1;
    }

    /*
     * If we didn't break out of the loop early, check for column count
     * mismatch.  (We do not report such mismatch if we found unequal column
     * values; is that a feature or a bug?)
     */
    if result {
        if i1 != ncolumns1 || i2 != ncolumns2 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!("cannot compare record types with different numbers of columns")
            );
        }
    }

    pfree(values1 as *mut c_void);
    pfree(nulls1 as *mut c_void);
    pfree(values2 as *mut c_void);
    pfree(nulls2 as *mut c_void);
    ReleaseTupleDesc(tupdesc1);
    ReleaseTupleDesc(tupdesc2);

    /* Avoid leaking memory when handed toasted input. */
    PG_FREE_IF_COPY(fcinfo, record1, 0);
    PG_FREE_IF_COPY(fcinfo, record2, 1);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn record_image_ne(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(!DatumGetBool(record_image_eq(fcinfo)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn record_image_lt(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(record_image_cmp(fcinfo) < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn record_image_gt(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(record_image_cmp(fcinfo) > 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn record_image_le(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(record_image_cmp(fcinfo) <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn record_image_ge(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(record_image_cmp(fcinfo) >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btrecordimagecmp(fcinfo: FunctionCallInfo) -> Datum {
    Int32GetDatum(record_image_cmp(fcinfo))
}

/*
 * Row type hash functions
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_record(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(hash_record);
    let record: HeapTupleHeader = PG_GETARG_HEAPTUPLEHEADER(fcinfo, 0);
    let mut result: uint32 = 0;
    let tupType: Oid;
    let tupTypmod: int32;
    let tupdesc: TupleDesc;
    let mut tuple = MaybeUninit::<HeapTupleData>::uninit();
    let tuple: *mut HeapTupleData = tuple.as_mut_ptr();
    let ncolumns: c_int;
    let mut my_extra: *mut RecordCompareData;
    let values: *mut Datum;
    let nulls: *mut bool;

    check_stack_depth(); /* recurses for record-type columns */

    /* Extract type info from tuple */
    tupType = HeapTupleHeaderGetTypeId(record);
    tupTypmod = HeapTupleHeaderGetTypMod(record);
    tupdesc = lookup_rowtype_tupdesc(tupType, tupTypmod);
    ncolumns = (*tupdesc).natts;

    /* Build temporary HeapTuple control structure */
    (*tuple).t_len = HeapTupleHeaderGetDatumLength(record);
    ItemPointerSetInvalid(&raw mut (*tuple).t_self);
    (*tuple).t_tableOid = InvalidOid;
    (*tuple).t_data = record;

    /*
     * We arrange to look up the needed hashing info just once per series of
     * calls, assuming the record type doesn't change underneath us.
     */
    my_extra = (*(*fcinfo).flinfo).fn_extra as *mut RecordCompareData;
    if my_extra.is_null() || (*my_extra).ncolumns < ncolumns {
        (*(*fcinfo).flinfo).fn_extra = MemoryContextAlloc(
            (*(*fcinfo).flinfo).fn_mcxt,
            offset_of!(RecordCompareData, columns)
                .wrapping_add((ncolumns as Size).wrapping_mul(size_of::<ColumnCompareData>())),
        );
        my_extra = (*(*fcinfo).flinfo).fn_extra as *mut RecordCompareData;
        (*my_extra).ncolumns = ncolumns;
        (*my_extra).record1_type = InvalidOid;
        (*my_extra).record1_typmod = 0;
    }

    if (*my_extra).record1_type != tupType || (*my_extra).record1_typmod != tupTypmod {
        MemSet(
            cmp_column(my_extra, 0),
            0,
            (ncolumns as Size).wrapping_mul(size_of::<ColumnCompareData>()),
        );
        (*my_extra).record1_type = tupType;
        (*my_extra).record1_typmod = tupTypmod;
    }

    /* Break down the tuple into fields */
    values = palloc_array::<Datum>(ncolumns as Size);
    nulls = palloc_array::<bool>(ncolumns as Size);
    heap_deform_tuple(tuple, tupdesc, values, nulls);

    let mut i: c_int = 0;
    while i < ncolumns {
        let att: Form_pg_attribute;
        let mut typentry: *mut TypeCacheEntry;
        let element_hash: uint32;

        att = TupleDescAttr(tupdesc, i);

        if (*att).attisdropped {
            i += 1;
            continue;
        }

        /*
         * Lookup the hash function if not done already
         */
        typentry = (*cmp_column(my_extra, i)).typentry;
        if typentry.is_null() || (*typentry).type_id != (*att).atttypid {
            typentry = lookup_type_cache((*att).atttypid, TYPECACHE_HASH_PROC_FINFO);
            if !OidIsValid((*typentry).hash_proc_finfo.fn_oid) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_FUNCTION),
                    errmsg!(
                        "could not identify a hash function for type %s",
                        format_type_be((*typentry).type_id)
                    )
                );
            }
            (*cmp_column(my_extra, i)).typentry = typentry;
        }

        /* Compute hash of element */
        if *nulls.offset(i as isize) {
            element_hash = 0;
        } else {
            LOCAL_FCINFO!(locfcinfo, 1);

            InitFunctionCallInfoData(
                locfcinfo,
                &raw mut (*typentry).hash_proc_finfo,
                1 as c_short,
                (*att).attcollation,
                null_mut(),
                null_mut(),
            );
            (*fcinfo_arg(locfcinfo, 0)).value = *values.offset(i as isize);
            (*fcinfo_arg(locfcinfo, 0)).isnull = false;
            element_hash = DatumGetUInt32(FunctionCallInvoke(locfcinfo));

            /* We don't expect hash support functions to return null */
            Assert!(!(*locfcinfo).isnull);
        }

        /* see hash_array() */
        result = (result << 5)
            .wrapping_sub(result)
            .wrapping_add(element_hash);
        i += 1;
    }

    pfree(values as *mut c_void);
    pfree(nulls as *mut c_void);
    ReleaseTupleDesc(tupdesc);

    /* Avoid leaking memory when handed toasted input. */
    PG_FREE_IF_COPY(fcinfo, record, 0);

    UInt32GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_record_extended(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(hash_record_extended);
    let record: HeapTupleHeader = PG_GETARG_HEAPTUPLEHEADER(fcinfo, 0);
    let seed: uint64 = PG_GETARG_INT64(fcinfo, 1) as uint64;
    let mut result: uint64 = 0;
    let tupType: Oid;
    let tupTypmod: int32;
    let tupdesc: TupleDesc;
    let mut tuple = MaybeUninit::<HeapTupleData>::uninit();
    let tuple: *mut HeapTupleData = tuple.as_mut_ptr();
    let ncolumns: c_int;
    let mut my_extra: *mut RecordCompareData;
    let values: *mut Datum;
    let nulls: *mut bool;

    check_stack_depth(); /* recurses for record-type columns */

    /* Extract type info from tuple */
    tupType = HeapTupleHeaderGetTypeId(record);
    tupTypmod = HeapTupleHeaderGetTypMod(record);
    tupdesc = lookup_rowtype_tupdesc(tupType, tupTypmod);
    ncolumns = (*tupdesc).natts;

    /* Build temporary HeapTuple control structure */
    (*tuple).t_len = HeapTupleHeaderGetDatumLength(record);
    ItemPointerSetInvalid(&raw mut (*tuple).t_self);
    (*tuple).t_tableOid = InvalidOid;
    (*tuple).t_data = record;

    /*
     * We arrange to look up the needed hashing info just once per series of
     * calls, assuming the record type doesn't change underneath us.
     */
    my_extra = (*(*fcinfo).flinfo).fn_extra as *mut RecordCompareData;
    if my_extra.is_null() || (*my_extra).ncolumns < ncolumns {
        (*(*fcinfo).flinfo).fn_extra = MemoryContextAlloc(
            (*(*fcinfo).flinfo).fn_mcxt,
            offset_of!(RecordCompareData, columns)
                .wrapping_add((ncolumns as Size).wrapping_mul(size_of::<ColumnCompareData>())),
        );
        my_extra = (*(*fcinfo).flinfo).fn_extra as *mut RecordCompareData;
        (*my_extra).ncolumns = ncolumns;
        (*my_extra).record1_type = InvalidOid;
        (*my_extra).record1_typmod = 0;
    }

    if (*my_extra).record1_type != tupType || (*my_extra).record1_typmod != tupTypmod {
        MemSet(
            cmp_column(my_extra, 0),
            0,
            (ncolumns as Size).wrapping_mul(size_of::<ColumnCompareData>()),
        );
        (*my_extra).record1_type = tupType;
        (*my_extra).record1_typmod = tupTypmod;
    }

    /* Break down the tuple into fields */
    values = palloc_array::<Datum>(ncolumns as Size);
    nulls = palloc_array::<bool>(ncolumns as Size);
    heap_deform_tuple(tuple, tupdesc, values, nulls);

    let mut i: c_int = 0;
    while i < ncolumns {
        let att: Form_pg_attribute;
        let mut typentry: *mut TypeCacheEntry;
        let element_hash: uint64;

        att = TupleDescAttr(tupdesc, i);

        if (*att).attisdropped {
            i += 1;
            continue;
        }

        /*
         * Lookup the hash function if not done already
         */
        typentry = (*cmp_column(my_extra, i)).typentry;
        if typentry.is_null() || (*typentry).type_id != (*att).atttypid {
            typentry = lookup_type_cache((*att).atttypid, TYPECACHE_HASH_EXTENDED_PROC_FINFO);
            if !OidIsValid((*typentry).hash_extended_proc_finfo.fn_oid) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_FUNCTION),
                    errmsg!(
                        "could not identify an extended hash function for type %s",
                        format_type_be((*typentry).type_id)
                    )
                );
            }
            (*cmp_column(my_extra, i)).typentry = typentry;
        }

        /* Compute hash of element */
        if *nulls.offset(i as isize) {
            element_hash = 0;
        } else {
            LOCAL_FCINFO!(locfcinfo, 2);

            InitFunctionCallInfoData(
                locfcinfo,
                &raw mut (*typentry).hash_extended_proc_finfo,
                2 as c_short,
                (*att).attcollation,
                null_mut(),
                null_mut(),
            );
            (*fcinfo_arg(locfcinfo, 0)).value = *values.offset(i as isize);
            (*fcinfo_arg(locfcinfo, 0)).isnull = false;
            (*fcinfo_arg(locfcinfo, 1)).value = Int64GetDatum(seed as int64);
            (*fcinfo_arg(locfcinfo, 1)).isnull = false;
            element_hash = DatumGetUInt64(FunctionCallInvoke(locfcinfo));

            /* We don't expect hash support functions to return null */
            Assert!(!(*locfcinfo).isnull);
        }

        /* see hash_array_extended() */
        result = (result << 5)
            .wrapping_sub(result)
            .wrapping_add(element_hash);
        i += 1;
    }

    pfree(values as *mut c_void);
    pfree(nulls as *mut c_void);
    ReleaseTupleDesc(tupdesc);

    /* Avoid leaking memory when handed toasted input. */
    PG_FREE_IF_COPY(fcinfo, record, 0);

    UInt64GetDatum(result)
}
