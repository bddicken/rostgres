/*-------------------------------------------------------------------------
 *
 * misc.rs
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/misc.rs
 *
 * Ported from misc.c.
 *
 * Port notes.
 *
 * The C's forward declaration of pg_input_is_valid_common() has no
 * counterpart.  _() is written gettext(), its expansion; `_` is not a Rust
 * identifier.  sys_fk_relationships[] is the table pg_sys generates from
 * catalog/system_fk_info.h (see src/pg_sys/include/catalog/system_fk_info.rs).
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_long, c_uchar, c_void};
use core::mem::{size_of, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::{ENOENT, ceil, errno, isnan, memmove, memset, strchr, strcmp, strlen};
use pg_sys::*;

pg_check_decl!(pg_num_nulls(_));
pg_check_decl!(pg_num_nonnulls(_));
pg_check_decl!(pg_error_on_null(_));
pg_check_decl!(current_database(_));
pg_check_decl!(current_query(_));
pg_check_decl!(pg_tablespace_databases(_));
pg_check_decl!(pg_tablespace_location(_));
pg_check_decl!(pg_sleep(_));
pg_check_decl!(pg_get_keywords(_));
pg_check_decl!(pg_get_catalog_foreign_keys(_));
pg_check_decl!(pg_typeof(_));
pg_check_decl!(pg_basetype(_));
pg_check_decl!(pg_collation_for(_));
pg_check_decl!(pg_relation_is_updatable(_));
pg_check_decl!(pg_column_is_updatable(_));
pg_check_decl!(pg_input_is_valid(_));
pg_check_decl!(pg_input_error_info(_));
pg_check_decl!(parse_ident(_));
pg_check_decl!(pg_current_logfile(_));
pg_check_decl!(pg_current_logfile_1arg(_));
pg_check_decl!(pg_get_replica_identity_index(_));
pg_check_decl!(any_value_transfn(_));

/*
 * structure to cache metadata needed in pg_input_is_valid_common
 */
#[repr(C)]
struct ValidIOData {
    typoid: Oid,
    typmod: int32,
    typname_constant: bool,
    typiofunc: Oid,
    typioparam: Oid,
    inputproc: FmgrInfo,
}

/*
 * Common subroutine for num_nulls() and num_nonnulls().
 * Returns true if successful, false if function should return NULL.
 * If successful, total argument count and number of nulls are
 * returned into *nargs and *nulls.
 */
unsafe fn count_nulls(fcinfo: FunctionCallInfo, nargs: *mut int32, nulls: *mut int32) -> bool {
    let mut count: int32 = 0;
    let mut i: c_int;

    /* Did we get a VARIADIC array argument, or separate arguments? */
    if get_fn_expr_variadic((*fcinfo).flinfo) {
        let arr: *mut ArrayType;
        let ndims: c_int;
        let nitems: c_int;
        let dims: *mut c_int;
        let mut bitmap: *mut uint8;

        /* PG_NARGS() is a short, promoted to int for the comparison */
        Assert!(PG_NARGS(fcinfo) as c_int == 1);

        /*
         * If we get a null as VARIADIC array argument, we can't say anything
         * useful about the number of elements, so return NULL.  This behavior
         * is consistent with other variadic functions - see concat_internal.
         */
        if PG_ARGISNULL(fcinfo, 0) {
            return false;
        }

        /*
         * Non-null argument had better be an array.  We assume that any call
         * context that could let get_fn_expr_variadic return true will have
         * checked that a VARIADIC-labeled parameter actually is an array.  So
         * it should be okay to just Assert that it's an array rather than
         * doing a full-fledged error check.
         */
        Assert!(OidIsValid(get_base_element_type(get_fn_expr_argtype(
            (*fcinfo).flinfo,
            0
        ))));

        /* OK, safe to fetch the array value */
        arr = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);

        /* Count the array elements */
        ndims = ARR_NDIM(arr);
        dims = ARR_DIMS(arr);
        nitems = ArrayGetNItems(ndims, dims);

        /* Count those that are NULL */
        bitmap = ARR_NULLBITMAP(arr);
        if !bitmap.is_null() {
            let mut bitmask: c_int = 1;

            i = 0;
            while i < nitems {
                /* the uint8 is promoted to int for the & */
                if (*bitmap as c_int & bitmask) == 0 {
                    count += 1;
                }

                bitmask <<= 1;
                if bitmask == 0x100 {
                    bitmap = bitmap.add(1);
                    bitmask = 1;
                }
                i += 1;
            }
        }

        *nargs = nitems;
        *nulls = count;
    } else {
        /* Separate arguments, so just count 'em */
        /* PG_NARGS() is a short, promoted to int for the comparison */
        i = 0;
        while i < PG_NARGS(fcinfo) as c_int {
            if PG_ARGISNULL(fcinfo, i as usize) {
                count += 1;
            }
            i += 1;
        }

        *nargs = PG_NARGS(fcinfo) as int32;
        *nulls = count;
    }

    true
}

/*
 * num_nulls()
 *	Count the number of NULL arguments
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_num_nulls(fcinfo: FunctionCallInfo) -> Datum {
    /* uninitialized in the C; count_nulls() sets both when it returns true */
    let mut nargs: int32 = 0;
    let mut nulls: int32 = 0;

    if !count_nulls(fcinfo, &raw mut nargs, &raw mut nulls) {
        PG_RETURN_NULL!(fcinfo);
    }

    Int32GetDatum(nulls)
}

/*
 * num_nonnulls()
 *	Count the number of non-NULL arguments
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_num_nonnulls(fcinfo: FunctionCallInfo) -> Datum {
    /* uninitialized in the C; count_nulls() sets both when it returns true */
    let mut nargs: int32 = 0;
    let mut nulls: int32 = 0;

    if !count_nulls(fcinfo, &raw mut nargs, &raw mut nulls) {
        PG_RETURN_NULL!(fcinfo);
    }

    Int32GetDatum(nargs.wrapping_sub(nulls))
}

/*
 * error_on_null()
 *	Check if the input is the NULL value
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_error_on_null(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_error_on_null);
    if PG_ARGISNULL(fcinfo, 0) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
            errmsg!("null value not allowed")
        );
    }

    PG_GETARG_DATUM(fcinfo, 0)
}

/*
 * current_database()
 *	Expose the current database to the user
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn current_database(_fcinfo: FunctionCallInfo) -> Datum {
    let db: Name;

    /* the int constant is converted to Size, palloc()'s parameter type */
    db = palloc(NAMEDATALEN as Size) as Name;

    namestrcpy(db, get_database_name(MyDatabaseId));
    NameGetDatum(db)
}

/*
 * current_query()
 *	Expose the current query to the user (useful in stored procedures)
 *	We might want to use ActivePortal->sourceText someday.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn current_query(fcinfo: FunctionCallInfo) -> Datum {
    /* there is no easy way to access the more concise 'query_string' */
    if !debug_query_string.is_null() {
        PointerGetDatum(cstring_to_text(debug_query_string))
    } else {
        PG_RETURN_NULL!(fcinfo);
    }
}

/* Function to find out which databases make use of a tablespace */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_tablespace_databases(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_tablespace_databases);
    let tablespaceOid: Oid = PG_GETARG_OID(fcinfo, 0);
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    let location: *mut c_char;
    let dirdesc: *mut DIR;
    let mut de: *mut dirent;

    /* the int flag is converted to uint32, the parameter's type */
    InitMaterializedSRF(fcinfo, MAT_SRF_USE_EXPECTED_DESC as uint32);

    /* each int constant is converted to Oid for the comparison */
    if tablespaceOid == GLOBALTABLESPACE_OID as Oid {
        ereport!(WARNING, errmsg!("global tablespace never has databases"));
        /* return empty tuplestore */
        return 0 as Datum;
    }

    if tablespaceOid == DEFAULTTABLESPACE_OID as Oid {
        /* a string literal assigned to a char * */
        location = c"base".as_ptr() as *mut c_char;
    } else {
        location = psprintf!(
            "%s/%u/%s",
            PG_TBLSPC_DIR,
            tablespaceOid,
            TABLESPACE_VERSION_DIRECTORY
        );
    }

    dirdesc = AllocateDir(location);

    if dirdesc.is_null() {
        /* the only expected error is ENOENT */
        if *errno() != ENOENT {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not open directory \"%s\": %m", location)
            );
        }
        ereport!(
            WARNING,
            errmsg!("%u is not a tablespace OID", tablespaceOid)
        );
        /* return empty tuplestore */
        return 0 as Datum;
    }

    /* while ((de = ReadDir(dirdesc, location)) != NULL) */
    loop {
        let datOid: Oid;
        let subdir: *mut c_char;
        let isempty: bool;
        /* uninitialized in the C; set before use */
        let mut values: [Datum; 1] = [0; 1];
        let mut nulls: [bool; 1] = [false; 1];

        de = ReadDir(dirdesc, location);
        if de.is_null() {
            break;
        }

        datOid = atooid((&raw const (*de).d_name).cast::<c_char>());

        /* this test skips . and .., but is awfully weak */
        if datOid == 0 {
            continue;
        }

        /* if database subdir is empty, don't report tablespace as used */

        subdir = psprintf!(
            "%s/%s",
            location,
            (&raw const (*de).d_name).cast::<c_char>()
        );
        isempty = directory_is_empty(subdir);
        pfree(subdir as *mut c_void);

        if isempty {
            continue; /* indeed, nothing in it */
        }

        values[0] = ObjectIdGetDatum(datOid);
        nulls[0] = false;

        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            values.as_ptr(),
            nulls.as_ptr(),
        );
    }

    FreeDir(dirdesc);
    0 as Datum
}

/*
 * pg_tablespace_location - get location for a tablespace
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_tablespace_location(fcinfo: FunctionCallInfo) -> Datum {
    let tablespaceOid: Oid = PG_GETARG_OID(fcinfo, 0);
    let tablespaceLoc: *mut c_char;

    /* Get LOCATION string from its OID */
    tablespaceLoc = get_tablespace_location(tablespaceOid);

    PointerGetDatum(cstring_to_text(tablespaceLoc))
}

/*
 * pg_sleep - delay for N seconds
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_sleep(fcinfo: FunctionCallInfo) -> Datum {
    let mut secs: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let usecs: int64;
    let endtime: TimestampTz;

    /*
     * Convert the delay to int64 microseconds, rounding up any fraction, and
     * silently limiting it to PG_INT64_MAX/2 microseconds (about 150K years)
     * to ensure the computation of endtime won't overflow.  Historically
     * we've treated NaN as "no wait", not an error, so keep that behavior.
     */
    if isnan(secs) != 0 || secs <= 0.0 {
        /* PG_RETURN_VOID() */
        return 0 as Datum;
    }
    /* the int64 constant is converted to double for the multiplication */
    secs *= USECS_PER_SEC as float8; /* we assume overflow will produce +Inf */
    secs = ceil(secs); /* round up any fractional microsecond */
    /*
     * secs is at least 1 here and Min() caps it at PG_INT64_MAX / 2, so the
     * conversion to int64 is in range.
     */
    usecs = Min(secs, (PG_INT64_MAX / 2) as float8) as int64;

    /*
     * We sleep using WaitLatch, to ensure that we'll wake up promptly if an
     * important signal (such as SIGALRM or SIGINT) arrives.  Because
     * WaitLatch's upper limit of delay is INT_MAX milliseconds, and the user
     * might ask for more than that, we sleep for at most 10 minutes and then
     * loop.
     *
     * By computing the intended stop time initially, we avoid accumulation of
     * extra delay across multiple sleeps.  This also ensures we won't delay
     * less than the specified time when WaitLatch is terminated early by a
     * non-query-canceling signal such as SIGHUP.
     */
    endtime = GetCurrentTimestamp().wrapping_add(usecs);

    loop {
        let delay: TimestampTz;
        let delay_ms: c_long;

        CHECK_FOR_INTERRUPTS();

        delay = endtime.wrapping_sub(GetCurrentTimestamp());
        /* the int 600 is converted to int64 for the multiplication */
        if delay >= 600 * USECS_PER_SEC {
            delay_ms = 600000;
        } else if delay > 0 {
            /* delay is below 600 seconds here: no overflow */
            delay_ms = ((delay + 999) / 1000) as c_long;
        } else {
            break;
        }

        /* the enum constant is converted to uint32, the parameter's type */
        WaitLatch(
            MyLatch,
            WL_LATCH_SET | WL_TIMEOUT | WL_EXIT_ON_PM_DEATH,
            delay_ms,
            WAIT_EVENT_PG_SLEEP as uint32,
        );
        ResetLatch(MyLatch);
    }

    /* PG_RETURN_VOID() */
    0 as Datum
}

/* Function to return the list of grammar keywords */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_keywords(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_get_keywords);
    let mut funcctx: *mut FuncCallContext;

    if SRF_IS_FIRSTCALL(fcinfo) {
        let oldcontext: MemoryContext;
        /* uninitialized in the C; get_call_result_type() sets it */
        let mut tupdesc: TupleDesc = null_mut();

        funcctx = SRF_FIRSTCALL_INIT(fcinfo);
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
            elog!(ERROR, "return type must be a row type");
        }
        (*funcctx).tuple_desc = tupdesc;
        (*funcctx).attinmeta = TupleDescGetAttInMetadata(tupdesc);

        MemoryContextSwitchTo(oldcontext);
    }

    funcctx = SRF_PERCALL_SETUP(fcinfo);

    /* the int is converted to uint64 for the comparison */
    if (*funcctx).call_cntr < ScanKeywords.num_keywords as uint64 {
        /* uninitialized in the C; every element is set below */
        let mut values: [*mut c_char; 5] = [null_mut(); 5];
        let tuple: HeapTuple;

        /* cast-away-const is ugly but alternatives aren't much better */
        /* call_cntr is converted to int, GetScanKeyword()'s parameter */
        values[0] =
            GetScanKeyword((*funcctx).call_cntr as c_int, &raw const ScanKeywords) as *mut c_char;

        /* the uint8 element is promoted to int for the switch */
        match *(&raw const ScanKeywordCategories)
            .cast::<uint8>()
            .add((*funcctx).call_cntr as usize) as c_int
        {
            UNRESERVED_KEYWORD => {
                values[1] = c"U".as_ptr() as *mut c_char;
                values[3] = gettext(c"unreserved".as_ptr());
            }
            COL_NAME_KEYWORD => {
                values[1] = c"C".as_ptr() as *mut c_char;
                values[3] = gettext(c"unreserved (cannot be function or type name)".as_ptr());
            }
            TYPE_FUNC_NAME_KEYWORD => {
                values[1] = c"T".as_ptr() as *mut c_char;
                values[3] = gettext(c"reserved (can be function or type name)".as_ptr());
            }
            RESERVED_KEYWORD => {
                values[1] = c"R".as_ptr() as *mut c_char;
                values[3] = gettext(c"reserved".as_ptr());
            }
            _ => {
                /* shouldn't be possible */
                values[1] = null_mut();
                values[3] = null_mut();
            }
        }

        if *(&raw const ScanKeywordBareLabel)
            .cast::<bool>()
            .add((*funcctx).call_cntr as usize)
        {
            values[2] = c"true".as_ptr() as *mut c_char;
            values[4] = gettext(c"can be bare label".as_ptr());
        } else {
            values[2] = c"false".as_ptr() as *mut c_char;
            values[4] = gettext(c"requires AS".as_ptr());
        }

        tuple = BuildTupleFromCStrings((*funcctx).attinmeta, values.as_mut_ptr());

        SRF_RETURN_NEXT!(fcinfo, funcctx, HeapTupleGetDatum(tuple));
    }

    SRF_RETURN_DONE!(fcinfo, funcctx);
}

/* Function to return the list of catalog foreign key relationships */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_catalog_foreign_keys(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_get_catalog_foreign_keys);
    let mut funcctx: *mut FuncCallContext;
    let mut arrayinp: *mut FmgrInfo;

    if SRF_IS_FIRSTCALL(fcinfo) {
        let oldcontext: MemoryContext;
        /* uninitialized in the C; get_call_result_type() sets it */
        let mut tupdesc: TupleDesc = null_mut();

        funcctx = SRF_FIRSTCALL_INIT(fcinfo);
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
            elog!(ERROR, "return type must be a row type");
        }
        (*funcctx).tuple_desc = BlessTupleDesc(tupdesc);

        /*
         * We use array_in to convert the C strings in sys_fk_relationships[]
         * to text arrays.  But we cannot use DirectFunctionCallN to call
         * array_in, and it wouldn't be very efficient if we could.  Fill an
         * FmgrInfo to use for the call.
         */
        arrayinp = palloc_object::<FmgrInfo>();
        /* the int constant is converted to Oid, the parameter's type */
        fmgr_info(F_ARRAY_IN as Oid, arrayinp);
        (*funcctx).user_fctx = arrayinp as *mut c_void;

        MemoryContextSwitchTo(oldcontext);
    }

    funcctx = SRF_PERCALL_SETUP(fcinfo);
    arrayinp = (*funcctx).user_fctx as *mut FmgrInfo;

    /* lengthof() is a size_t, compared with the uint64 */
    if (*funcctx).call_cntr < sys_fk_relationships.len() as uint64 {
        /* &sys_fk_relationships[funcctx->call_cntr], in bounds by the test above */
        let fkrel: *const SysFKRelationship = sys_fk_relationships
            .as_ptr()
            .add((*funcctx).call_cntr as usize);
        /* uninitialized in the C; every element is set below */
        let mut values: [Datum; 6] = [0; 6];
        let mut nulls: [bool; 6] = [false; 6];
        let tuple: HeapTuple;

        memset(
            nulls.as_mut_ptr() as *mut c_void,
            false as c_int,
            size_of_val(&nulls),
        );

        values[0] = ObjectIdGetDatum((*fkrel).fk_table);
        /* the int constant TEXTOID is converted to Oid, the parameter's type */
        values[1] = FunctionCall3(
            arrayinp,
            CStringGetDatum((*fkrel).fk_columns),
            ObjectIdGetDatum(TEXTOID as Oid),
            Int32GetDatum(-1),
        );
        values[2] = ObjectIdGetDatum((*fkrel).pk_table);
        values[3] = FunctionCall3(
            arrayinp,
            CStringGetDatum((*fkrel).pk_columns),
            ObjectIdGetDatum(TEXTOID as Oid),
            Int32GetDatum(-1),
        );
        values[4] = BoolGetDatum((*fkrel).is_array);
        values[5] = BoolGetDatum((*fkrel).is_opt);

        tuple = heap_form_tuple((*funcctx).tuple_desc, values.as_ptr(), nulls.as_ptr());

        SRF_RETURN_NEXT!(fcinfo, funcctx, HeapTupleGetDatum(tuple));
    }

    SRF_RETURN_DONE!(fcinfo, funcctx);
}

/*
 * Return the type of the argument.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_typeof(fcinfo: FunctionCallInfo) -> Datum {
    ObjectIdGetDatum(get_fn_expr_argtype((*fcinfo).flinfo, 0))
}

/*
 * Return the base type of the argument.
 *		If the given type is a domain, return its base type;
 *		otherwise return the type's own OID.
 *		Return NULL if the type OID doesn't exist or points to a
 *		non-existent base type.
 *
 * This is a SQL-callable version of getBaseType().  Unlike that function,
 * we don't want to fail for a bogus type OID; this is helpful to keep race
 * conditions from turning into query failures when scanning the catalogs.
 * Hence we need our own implementation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_basetype(fcinfo: FunctionCallInfo) -> Datum {
    let mut typid: Oid = PG_GETARG_OID(fcinfo, 0);

    /*
     * We loop to find the bottom base type in a stack of domains.
     */
    loop {
        let tup: HeapTuple;
        let typTup: Form_pg_type;

        tup = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typid));
        if !HeapTupleIsValid(tup) {
            PG_RETURN_NULL!(fcinfo); /* return NULL for bogus OID */
        }
        typTup = GETSTRUCT(tup) as Form_pg_type;
        /* the char is promoted to int and compared with the char constant */
        if (*typTup).typtype as c_int != TYPTYPE_DOMAIN as c_int {
            /* Not a domain, so done */
            ReleaseSysCache(tup);
            break;
        }

        typid = (*typTup).typbasetype;
        ReleaseSysCache(tup);
    }

    ObjectIdGetDatum(typid)
}

/*
 * Implementation of the COLLATE FOR expression; returns the collation
 * of the argument.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_collation_for(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_collation_for);
    let typeid: Oid;
    let collid: Oid;

    typeid = get_fn_expr_argtype((*fcinfo).flinfo, 0);
    if typeid == 0 {
        PG_RETURN_NULL!(fcinfo);
    }
    /* the int constant is converted to Oid for the comparison */
    if !type_is_collatable(typeid) && typeid != UNKNOWNOID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "collations are not supported by type %s",
                format_type_be(typeid)
            )
        );
    }

    collid = PG_GET_COLLATION(fcinfo);
    if collid == 0 {
        PG_RETURN_NULL!(fcinfo);
    }
    PointerGetDatum(cstring_to_text(generate_collation_name(collid)))
}

/*
 * pg_relation_is_updatable - determine which update events the specified
 * relation supports.
 *
 * This relies on relation_is_updatable() in rewriteHandler.c, which see
 * for additional information.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_relation_is_updatable(fcinfo: FunctionCallInfo) -> Datum {
    let reloid: Oid = PG_GETARG_OID(fcinfo, 0);
    let include_triggers: bool = PG_GETARG_BOOL(fcinfo, 1);

    Int32GetDatum(relation_is_updatable(
        reloid,
        NIL,
        include_triggers,
        null_mut(),
    ))
}

/*
 * pg_column_is_updatable - determine whether a column is updatable
 *
 * This function encapsulates the decision about just what
 * information_schema.columns.is_updatable actually means.  It's not clear
 * whether deletability of the column's relation should be required, so
 * we want that decision in C code where we could change it without initdb.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_column_is_updatable(fcinfo: FunctionCallInfo) -> Datum {
    let reloid: Oid = PG_GETARG_OID(fcinfo, 0);
    let attnum: AttrNumber = PG_GETARG_INT16(fcinfo, 1);
    /* computed in int and converted (truncated) to AttrNumber */
    let col: AttrNumber = (attnum as c_int - FirstLowInvalidHeapAttributeNumber) as AttrNumber;
    let include_triggers: bool = PG_GETARG_BOOL(fcinfo, 2);
    let events: c_int;

    /* System columns are never updatable */
    if attnum <= 0 {
        return BoolGetDatum(false);
    }

    /* the AttrNumber is promoted to int, bms_make_singleton()'s parameter */
    events = relation_is_updatable(
        reloid,
        NIL,
        include_triggers,
        bms_make_singleton(col as c_int),
    );

    /* We require both updatability and deletability of the relation */
    /* #define REQ_EVENTS ((1 << CMD_UPDATE) | (1 << CMD_DELETE)) */
    /* the enum constants are ints in C */
    const REQ_EVENTS: c_int = (1 << CMD_UPDATE as c_int) | (1 << CMD_DELETE as c_int);

    BoolGetDatum((events & REQ_EVENTS) == REQ_EVENTS)
}

/*
 * pg_input_is_valid - test whether string is valid input for datatype.
 *
 * Returns true if OK, false if not.
 *
 * This will only work usefully if the datatype's input function has been
 * updated to return "soft" errors via errsave/ereturn.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_input_is_valid(fcinfo: FunctionCallInfo) -> Datum {
    let txt: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let typname: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    /* {T_ErrorSaveContext}: the other members are zero-initialized */
    let mut escontext: ErrorSaveContext = ErrorSaveContext {
        type_: T_ErrorSaveContext,
        error_occurred: false,
        details_wanted: false,
        error_data: null_mut(),
    };

    BoolGetDatum(pg_input_is_valid_common(
        fcinfo,
        txt,
        typname,
        &raw mut escontext,
    ))
}

/*
 * pg_input_error_info - test whether string is valid input for datatype.
 *
 * Returns NULL if OK, else the primary message, detail message, hint message
 * and sql error code from the error.
 *
 * This will only work usefully if the datatype's input function has been
 * updated to return "soft" errors via errsave/ereturn.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_input_error_info(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_input_error_info);
    let txt: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let typname: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    /* {T_ErrorSaveContext}: the other members are zero-initialized */
    let mut escontext: ErrorSaveContext = ErrorSaveContext {
        type_: T_ErrorSaveContext,
        error_occurred: false,
        details_wanted: false,
        error_data: null_mut(),
    };
    /* uninitialized in the C; get_call_result_type() sets it */
    let mut tupdesc: TupleDesc = null_mut();
    /*
     * values and isnull are uninitialized in the C.  isnull is filled in
     * below; when every element is null, values is never read.
     */
    let mut values: [Datum; 4] = [0; 4];
    let mut isnull: [bool; 4] = [false; 4];

    if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
        elog!(ERROR, "return type must be a row type");
    }

    /* Enable details_wanted */
    escontext.details_wanted = true;

    if pg_input_is_valid_common(fcinfo, txt, typname, &raw mut escontext) {
        memset(
            isnull.as_mut_ptr() as *mut c_void,
            true as c_int,
            size_of_val(&isnull),
        );
    } else {
        let sqlstate: *mut c_char;

        Assert!(escontext.error_occurred);
        Assert!(!escontext.error_data.is_null());
        Assert!(!(*escontext.error_data).message.is_null());

        memset(
            isnull.as_mut_ptr() as *mut c_void,
            false as c_int,
            size_of_val(&isnull),
        );

        values[0] = CStringGetTextDatum((*escontext.error_data).message);

        if !(*escontext.error_data).detail.is_null() {
            values[1] = CStringGetTextDatum((*escontext.error_data).detail);
        } else {
            isnull[1] = true;
        }

        if !(*escontext.error_data).hint.is_null() {
            values[2] = CStringGetTextDatum((*escontext.error_data).hint);
        } else {
            isnull[2] = true;
        }

        sqlstate = unpack_sql_state((*escontext.error_data).sqlerrcode);
        values[3] = CStringGetTextDatum(sqlstate);
    }

    HeapTupleGetDatum(heap_form_tuple(tupdesc, values.as_ptr(), isnull.as_ptr()))
}

/* Common subroutine for the above */
unsafe fn pg_input_is_valid_common(
    fcinfo: FunctionCallInfo,
    txt: *mut text,
    typname: *mut text,
    escontext: *mut ErrorSaveContext,
) -> bool {
    let str: *mut c_char = text_to_cstring(txt);
    let mut my_extra: *mut ValidIOData;
    /* uninitialized in the C; InputFunctionCallSafe() sets it */
    let mut converted: Datum = 0;

    /*
     * We arrange to look up the needed I/O info just once per series of
     * calls, assuming the data type doesn't change underneath us.
     */
    my_extra = (*(*fcinfo).flinfo).fn_extra as *mut ValidIOData;
    if my_extra.is_null() {
        (*(*fcinfo).flinfo).fn_extra =
            MemoryContextAlloc((*(*fcinfo).flinfo).fn_mcxt, size_of::<ValidIOData>());
        my_extra = (*(*fcinfo).flinfo).fn_extra as *mut ValidIOData;
        (*my_extra).typoid = InvalidOid;
        /* Detect whether typname argument is constant. */
        (*my_extra).typname_constant = get_fn_expr_arg_stable((*fcinfo).flinfo, 1);
    }

    /*
     * If the typname argument is constant, we only need to parse it the first
     * time through.
     */
    if (*my_extra).typoid == InvalidOid || !(*my_extra).typname_constant {
        let typnamestr: *mut c_char = text_to_cstring(typname);
        /* uninitialized in the C; parseTypeString() sets it or errors out */
        let mut typoid: Oid = 0;

        /* Parse type-name argument to obtain type OID and encoded typmod. */
        parseTypeString(
            typnamestr,
            &raw mut typoid,
            &raw mut (*my_extra).typmod,
            null_mut(),
        );

        /* Update type-specific info if typoid changed. */
        if (*my_extra).typoid != typoid {
            getTypeInputInfo(
                typoid,
                &raw mut (*my_extra).typiofunc,
                &raw mut (*my_extra).typioparam,
            );
            fmgr_info_cxt(
                (*my_extra).typiofunc,
                &raw mut (*my_extra).inputproc,
                (*(*fcinfo).flinfo).fn_mcxt,
            );
            (*my_extra).typoid = typoid;
        }
    }

    /* Now we can try to perform the conversion. */
    InputFunctionCallSafe(
        &raw mut (*my_extra).inputproc,
        str,
        (*my_extra).typioparam,
        (*my_extra).typmod,
        escontext as *mut Node,
        &raw mut converted,
    )
}

/*
 * Is character a valid identifier start?
 * Must match scan.l's {ident_start} character class.
 */
fn is_ident_start(c: c_uchar) -> bool {
    /* Underscores and ASCII letters are OK */
    if c == b'_' {
        return true;
    }
    if (c >= b'a' && c <= b'z') || (c >= b'A' && c <= b'Z') {
        return true;
    }
    /* Any high-bit-set character is OK (might be part of a multibyte char) */
    /* the twin takes a char; the macro casts it back to unsigned char */
    if IS_HIGHBIT_SET(c as c_char) != 0 {
        return true;
    }
    false
}

/*
 * Is character a valid identifier continuation?
 * Must match scan.l's {ident_cont} character class.
 */
fn is_ident_cont(c: c_uchar) -> bool {
    /* Can be digit or dollar sign ... */
    if (c >= b'0' && c <= b'9') || c == b'$' {
        return true;
    }
    /* ... or an identifier start character */
    is_ident_start(c)
}

/*
 * parse_ident - parse a SQL qualified identifier into separate identifiers.
 * When strict mode is active (second parameter), then any chars after
 * the last identifier are disallowed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parse_ident(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(parse_ident);
    let qualname: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let strict: bool = PG_GETARG_BOOL(fcinfo, 1);
    let qualname_str: *mut c_char = text_to_cstring(qualname);
    let mut astate: *mut ArrayBuildState = null_mut();
    let mut nextp: *mut c_char;
    let mut after_dot: bool = false;

    /*
     * The code below scribbles on qualname_str in some cases, so we should
     * reconvert qualname if we need to show the original string in error
     * messages.
     */
    nextp = qualname_str;

    /* skip leading whitespace */
    while scanner_isspace(*nextp) {
        nextp = nextp.add(1);
    }

    loop {
        let curname: *mut c_char;
        let mut missing_ident: bool = true;

        if *nextp == b'"' as c_char {
            let mut endp: *mut c_char;

            curname = nextp.add(1);
            loop {
                endp = strchr(nextp.add(1), b'"' as c_int);
                if endp.is_null() {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                        errmsg!(
                            "string is not a valid identifier: \"%s\"",
                            text_to_cstring(qualname)
                        ),
                        errdetail!("String has unclosed double quotes.")
                    );
                }
                if *endp.add(1) != b'"' as c_char {
                    break;
                }
                memmove(
                    endp as *mut c_void,
                    endp.add(1) as *const c_void,
                    strlen(endp),
                );
                nextp = endp;
            }
            nextp = endp.add(1);
            *endp = b'\0' as c_char;

            if endp.offset_from(curname) == 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "string is not a valid identifier: \"%s\"",
                        text_to_cstring(qualname)
                    ),
                    errdetail!("Quoted identifier must not be empty.")
                );
            }

            /* the int constant TEXTOID is converted to Oid, the parameter's type */
            astate = accumArrayResult(
                astate,
                CStringGetTextDatum(curname),
                false,
                TEXTOID as Oid,
                CurrentMemoryContext,
            );
            missing_ident = false;
        } else if is_ident_start(*nextp as c_uchar) {
            let downname: *mut c_char;
            let len: c_int;
            let part: *mut text;

            /* curname = nextp++; */
            curname = nextp;
            nextp = nextp.add(1);
            while is_ident_cont(*nextp as c_uchar) {
                nextp = nextp.add(1);
            }

            /* the ptrdiff_t is converted to int by the assignment */
            len = nextp.offset_from(curname) as c_int;

            /*
             * We don't implicitly truncate identifiers. This is useful for
             * allowing the user to check for specific parts of the identifier
             * being too long. It's easy enough for the user to get the
             * truncated names by casting our output to name[].
             */
            downname = downcase_identifier(curname, len, false, false);
            part = cstring_to_text_with_len(downname, len);
            astate = accumArrayResult(
                astate,
                PointerGetDatum(part),
                false,
                TEXTOID as Oid,
                CurrentMemoryContext,
            );
            missing_ident = false;
        }

        if missing_ident {
            /* Different error messages based on where we failed. */
            if *nextp == b'.' as c_char {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "string is not a valid identifier: \"%s\"",
                        text_to_cstring(qualname)
                    ),
                    errdetail!("No valid identifier before \".\".")
                );
            } else if after_dot {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "string is not a valid identifier: \"%s\"",
                        text_to_cstring(qualname)
                    ),
                    errdetail!("No valid identifier after \".\".")
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "string is not a valid identifier: \"%s\"",
                        text_to_cstring(qualname)
                    )
                );
            }
        }

        while scanner_isspace(*nextp) {
            nextp = nextp.add(1);
        }

        if *nextp == b'.' as c_char {
            after_dot = true;
            nextp = nextp.add(1);
            while scanner_isspace(*nextp) {
                nextp = nextp.add(1);
            }
        } else if *nextp == b'\0' as c_char {
            break;
        } else {
            if strict {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "string is not a valid identifier: \"%s\"",
                        text_to_cstring(qualname)
                    )
                );
            }
            break;
        }
    }

    makeArrayResult(astate, CurrentMemoryContext)
}

/*
 * pg_current_logfile
 *
 * Report current log file used by log collector by scanning current_logfiles.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_current_logfile(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_current_logfile);
    let fd: *mut FILE;
    /* uninitialized in the C; fgets() fills it */
    let mut lbuffer: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let logfmt: *mut c_char;

    /* The log format parameter is optional */
    /* PG_NARGS() is a short, promoted to int for the comparison */
    if PG_NARGS(fcinfo) as c_int == 0 || PG_ARGISNULL(fcinfo, 0) {
        logfmt = null_mut();
    } else {
        logfmt = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));

        if strcmp(logfmt, c"stderr".as_ptr()) != 0
            && strcmp(logfmt, c"csvlog".as_ptr()) != 0
            && strcmp(logfmt, c"jsonlog".as_ptr()) != 0
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("log format \"%s\" is not supported", logfmt),
                errhint!("The supported log formats are \"stderr\", \"csvlog\", and \"jsonlog\".")
            );
        }
    }

    fd = AllocateFile(LOG_METAINFO_DATAFILE.as_ptr(), c"r".as_ptr());
    if fd.is_null() {
        if *errno() != ENOENT {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not read file \"%s\": %m", LOG_METAINFO_DATAFILE)
            );
        }
        PG_RETURN_NULL!(fcinfo);
    }

    /* #ifdef WIN32 */
    /* syslogger.c writes CRLF line endings on Windows */
    /*
     * pg_sys has no declarations of _setmode(), _fileno() or _O_TEXT yet, so
     * a Windows build fails to compile here until they are added.
     */
    #[cfg(windows)]
    _setmode(_fileno(fd), _O_TEXT);
    /* #endif */

    /*
     * Read the file to gather current log filename(s) registered by the
     * syslogger.
     */
    /* sizeof(lbuffer) is converted to int, fgets()'s parameter type */
    while !fgets(lbuffer.as_mut_ptr(), size_of_val(&lbuffer) as c_int, fd).is_null() {
        let log_format: *mut c_char;
        let mut log_filepath: *mut c_char;
        let nlpos: *mut c_char;

        /* Extract log format and log file path from the line. */
        log_format = lbuffer.as_mut_ptr();
        log_filepath = strchr(lbuffer.as_ptr(), b' ' as c_int);
        if log_filepath.is_null() {
            /* Uh oh.  No space found, so file content is corrupted. */
            elog!(
                ERROR,
                "missing space character in \"%s\"",
                LOG_METAINFO_DATAFILE
            );
            /* break; (unreachable: elog(ERROR) does not return) */
        }

        *log_filepath = b'\0' as c_char;
        log_filepath = log_filepath.add(1);
        nlpos = strchr(log_filepath, b'\n' as c_int);
        if nlpos.is_null() {
            /* Uh oh.  No newline found, so file content is corrupted. */
            elog!(
                ERROR,
                "missing newline character in \"%s\"",
                LOG_METAINFO_DATAFILE
            );
            /* break; (unreachable: elog(ERROR) does not return) */
        }
        *nlpos = b'\0' as c_char;

        if logfmt.is_null() || strcmp(logfmt, log_format) == 0 {
            FreeFile(fd);
            return PointerGetDatum(cstring_to_text(log_filepath));
        }
    }

    /* Close the current log filename file. */
    FreeFile(fd);

    PG_RETURN_NULL!(fcinfo);
}

/*
 * Report current log file used by log collector (1 argument version)
 *
 * note: this wrapper is necessary to pass the sanity check in opr_sanity,
 * which checks that all built-in functions that share the implementing C
 * function take the same number of arguments
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_current_logfile_1arg(fcinfo: FunctionCallInfo) -> Datum {
    pg_current_logfile(fcinfo)
}

/*
 * SQL wrapper around RelationGetReplicaIndex().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_replica_identity_index(fcinfo: FunctionCallInfo) -> Datum {
    let reloid: Oid = PG_GETARG_OID(fcinfo, 0);
    let idxoid: Oid;
    let rel: Relation;

    /* the int constant is converted to LOCKMODE, the parameter's type */
    rel = table_open(reloid, AccessShareLock as LOCKMODE);
    idxoid = RelationGetReplicaIndex(rel);
    table_close(rel, AccessShareLock as LOCKMODE);

    if OidIsValid(idxoid) {
        ObjectIdGetDatum(idxoid)
    } else {
        PG_RETURN_NULL!(fcinfo);
    }
}

/*
 * Transition function for the ANY_VALUE aggregate
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn any_value_transfn(fcinfo: FunctionCallInfo) -> Datum {
    PG_GETARG_DATUM(fcinfo, 0)
}
