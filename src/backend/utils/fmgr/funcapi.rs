/*-------------------------------------------------------------------------
 *
 * funcapi.rs
 *	  Utility and convenience functions for fmgr functions that return
 *	  sets and/or composite types, or deal with VARIADIC inputs.
 *
 * Copyright (c) 2002-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/fmgr/funcapi.rs
 *
 * Ported from funcapi.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(InitMaterializedSRF(_, _));
pg_check_decl!(init_MultiFuncCall(_));
pg_check_decl!(per_MultiFuncCall(_));
pg_check_decl!(end_MultiFuncCall(_, _));
pg_check_decl!(get_call_result_type(_, _, _));
pg_check_decl!(get_expr_result_type(_, _, _));
pg_check_decl!(get_func_result_type(_, _, _));
pg_check_decl!(get_expr_result_tupdesc(_, _));
pg_check_decl!(resolve_polymorphic_argtypes(_, _, _, _));
pg_check_decl!(get_func_arg_info(_, _, _, _));
pg_check_decl!(get_func_trftypes(_, _));
pg_check_decl!(get_func_input_arg_names(_, _, _));
pg_check_decl!(get_func_result_name(_));
pg_check_decl!(build_function_result_tupdesc_t(_));
pg_check_decl!(build_function_result_tupdesc_d(_, _, _, _));
pg_check_decl!(RelationNameGetTupleDesc(_));
pg_check_decl!(TypeGetTupleDesc(_, _));
pg_check_decl!(extract_variadic_args(_, _, _, _, _, _));

#[repr(C)]
#[allow(non_camel_case_types)]
struct polymorphic_actuals {
    anyelement_type: Oid,    /* anyelement mapping, if known */
    anyarray_type: Oid,      /* anyarray mapping, if known */
    anyrange_type: Oid,      /* anyrange mapping, if known */
    anymultirange_type: Oid, /* anymultirange mapping, if known */
}

/*
 * InitMaterializedSRF
 *
 * Helper function to build the state of a set-returning function used
 * in the context of a single call with materialize mode.  This code
 * includes sanity checks on ReturnSetInfo, creates the Tuplestore and
 * the TupleDesc used with the function and stores them into the
 * function's ReturnSetInfo.
 *
 * "flags" can be set to MAT_SRF_USE_EXPECTED_DESC, to use the tuple
 * descriptor coming from expectedDesc, which is the tuple descriptor
 * expected by the caller.  MAT_SRF_BLESS can be set to complete the
 * information associated to the tuple descriptor, which is necessary
 * in some cases where the tuple descriptor comes from a transient
 * RECORD datatype.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitMaterializedSRF(fcinfo: FunctionCallInfo, flags: uint32) {
    pg_func!(InitMaterializedSRF);
    let random_access: bool;
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    let tupstore: *mut Tuplestorestate;
    let old_context: MemoryContext;
    let per_query_ctx: MemoryContext;
    /* uninitialized in the C; get_call_result_type() sets it */
    let mut stored_tupdesc: TupleDesc = null_mut();

    /* check to see if caller supports returning a tuplestore */
    if rsinfo.is_null() || !IsA(rsinfo, T_ReturnSetInfo) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("set-valued function called in context that cannot accept a set")
        );
    }
    if ((*rsinfo).allowedModes & SFRM_Materialize as c_int) == 0
        || ((flags & MAT_SRF_USE_EXPECTED_DESC as uint32) != 0 && (*rsinfo).expectedDesc.is_null())
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("materialize mode required, but it is not allowed in this context")
        );
    }

    /*
     * Store the tuplestore and the tuple descriptor in ReturnSetInfo.  This
     * must be done in the per-query memory context.
     */
    per_query_ctx = (*(*rsinfo).econtext).ecxt_per_query_memory;
    old_context = MemoryContextSwitchTo(per_query_ctx);

    /* build a tuple descriptor for our result type */
    if (flags & MAT_SRF_USE_EXPECTED_DESC as uint32) != 0 {
        stored_tupdesc = CreateTupleDescCopy((*rsinfo).expectedDesc);
    } else if get_call_result_type(fcinfo, null_mut(), &raw mut stored_tupdesc)
        != TYPEFUNC_COMPOSITE
    {
        elog!(ERROR, "return type must be a row type");
    }

    /* If requested, bless the tuple descriptor */
    if (flags & MAT_SRF_BLESS as uint32) != 0 {
        BlessTupleDesc(stored_tupdesc);
    }

    random_access = ((*rsinfo).allowedModes & SFRM_Materialize_Random as c_int) != 0;

    tupstore = tuplestore_begin_heap(random_access, false, work_mem);
    (*rsinfo).returnMode = SFRM_Materialize;
    (*rsinfo).setResult = tupstore;
    (*rsinfo).setDesc = stored_tupdesc;
    MemoryContextSwitchTo(old_context);
}

/*
 * init_MultiFuncCall
 * Create an empty FuncCallContext data structure
 * and do some other basic Multi-function call setup
 * and error checking
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn init_MultiFuncCall(fcinfo: FunctionCallInfo) -> *mut FuncCallContext {
    pg_func!(init_MultiFuncCall);
    let retval: *mut FuncCallContext;

    /*
     * Bail if we're called in the wrong context
     */
    if (*fcinfo).resultinfo.is_null() || !IsA((*fcinfo).resultinfo, T_ReturnSetInfo) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("set-valued function called in context that cannot accept a set")
        );
    }

    if (*(*fcinfo).flinfo).fn_extra.is_null() {
        /*
         * First call
         */
        let rsi: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
        let multi_call_ctx: MemoryContext;

        /*
         * Create a suitably long-lived context to hold cross-call data
         */
        multi_call_ctx = AllocSetContextCreate(
            (*(*fcinfo).flinfo).fn_mcxt,
            c"SRF multi-call context",
            /* ALLOCSET_SMALL_SIZES */
            ALLOCSET_SMALL_MINSIZE as Size,
            ALLOCSET_SMALL_INITSIZE as Size,
            ALLOCSET_SMALL_MAXSIZE as Size,
        );

        /*
         * Allocate suitably long-lived space and zero it
         */
        retval = MemoryContextAllocZero(multi_call_ctx, size_of::<FuncCallContext>())
            as *mut FuncCallContext;

        /*
         * initialize the elements
         */
        (*retval).call_cntr = 0;
        (*retval).max_calls = 0;
        (*retval).user_fctx = null_mut();
        (*retval).attinmeta = null_mut();
        (*retval).tuple_desc = null_mut();
        (*retval).multi_call_memory_ctx = multi_call_ctx;

        /*
         * save the pointer for cross-call use
         */
        (*(*fcinfo).flinfo).fn_extra = retval as *mut c_void;

        /*
         * Ensure we will get shut down cleanly if the exprcontext is not run
         * to completion.
         */
        RegisterExprContextCallback(
            (*rsi).econtext,
            Some(shutdown_MultiFuncCall),
            PointerGetDatum((*fcinfo).flinfo),
        );
    } else {
        /* second and subsequent calls */
        elog!(ERROR, "init_MultiFuncCall cannot be called more than once");

        /*
         * never reached, but keep compiler happy: the C sets retval = NULL
         * here, which Rust rejects as unreachable code.
         */
    }

    retval
}

/*
 * per_MultiFuncCall
 *
 * Do Multi-function per-call setup
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn per_MultiFuncCall(fcinfo: FunctionCallInfo) -> *mut FuncCallContext {
    let retval: *mut FuncCallContext = (*(*fcinfo).flinfo).fn_extra as *mut FuncCallContext;

    retval
}

/*
 * end_MultiFuncCall
 * Clean up after init_MultiFuncCall
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn end_MultiFuncCall(
    fcinfo: FunctionCallInfo,
    funcctx: *mut FuncCallContext,
) {
    let rsi: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;

    /* Deregister the shutdown callback */
    UnregisterExprContextCallback(
        (*rsi).econtext,
        Some(shutdown_MultiFuncCall),
        PointerGetDatum((*fcinfo).flinfo),
    );

    /* But use it to do the real work */
    shutdown_MultiFuncCall(PointerGetDatum((*fcinfo).flinfo));
}

/*
 * shutdown_MultiFuncCall
 * Shutdown function to clean up after init_MultiFuncCall
 *
 * Static in the C, but registered as an ExprContext callback, so it has the
 * C ABI.  UnregisterExprContextCallback() finds it by comparing function
 * addresses, which is right as long as no other function in this crate has
 * an identical body (RULES.md, section 3).
 */
#[unsafe(link_section = pg_sys::fn_address_section!("mfcshut"))]
unsafe extern "C" fn shutdown_MultiFuncCall(arg: Datum) {
    let flinfo: *mut FmgrInfo = DatumGetPointer(arg) as *mut FmgrInfo;
    let funcctx: *mut FuncCallContext = (*flinfo).fn_extra as *mut FuncCallContext;

    /* unbind from flinfo */
    (*flinfo).fn_extra = null_mut();

    /*
     * Delete context that holds all multi-call data, including the
     * FuncCallContext itself
     */
    MemoryContextDelete((*funcctx).multi_call_memory_ctx);
}

/*
 * get_call_result_type
 *		Given a function's call info record, determine the kind of datatype
 *		it is supposed to return.  If resultTypeId isn't NULL, *resultTypeId
 *		receives the actual datatype OID (this is mainly useful for scalar
 *		result types).  If resultTupleDesc isn't NULL, *resultTupleDesc
 *		receives a pointer to a TupleDesc when the result is of a composite
 *		type, or NULL when it's a scalar result.
 *
 * One hard case that this handles is resolution of actual rowtypes for
 * functions returning RECORD (from either the function's OUT parameter
 * list, or a ReturnSetInfo context node).  TYPEFUNC_RECORD is returned
 * only when we couldn't resolve the actual rowtype for lack of information.
 *
 * The other hard case that this handles is resolution of polymorphism.
 * We will never return polymorphic pseudotypes (ANYELEMENT etc), either
 * as a scalar result type or as a component of a rowtype.
 *
 * This function is relatively expensive --- in a function returning set,
 * try to call it only the first time through.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_call_result_type(
    fcinfo: FunctionCallInfo,
    resultTypeId: *mut Oid,
    resultTupleDesc: *mut TupleDesc,
) -> TypeFuncClass {
    internal_get_result_type(
        (*(*fcinfo).flinfo).fn_oid,
        (*(*fcinfo).flinfo).fn_expr,
        (*fcinfo).resultinfo as *mut ReturnSetInfo,
        resultTypeId,
        resultTupleDesc,
    )
}

/*
 * get_expr_result_type
 *		As above, but work from a calling expression node tree
 *
 * Beware of using this on the funcexpr of a RTE that has a coldeflist.
 * The correct conclusion in such cases is always that the function returns
 * RECORD with the columns defined by the coldeflist fields (funccolnames etc).
 * If it does not, it's the executor's responsibility to catch the discrepancy
 * at runtime; but code processing the query in advance of that point might
 * come to inconsistent conclusions if it checks the actual expression.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_expr_result_type(
    expr: *mut Node,
    resultTypeId: *mut Oid,
    resultTupleDesc: *mut TupleDesc,
) -> TypeFuncClass {
    let result: TypeFuncClass;

    if !expr.is_null() && IsA(expr, T_FuncExpr) {
        result = internal_get_result_type(
            (*(expr as *mut FuncExpr)).funcid,
            expr,
            null_mut(),
            resultTypeId,
            resultTupleDesc,
        );
    } else if !expr.is_null() && IsA(expr, T_OpExpr) {
        result = internal_get_result_type(
            get_opcode((*(expr as *mut OpExpr)).opno),
            expr,
            null_mut(),
            resultTypeId,
            resultTupleDesc,
        );
    } else if !expr.is_null()
        && IsA(expr, T_RowExpr)
        && (*(expr as *mut RowExpr)).row_typeid == RECORDOID as Oid
    {
        /* We can resolve the record type by generating the tupdesc directly */
        let rexpr: *mut RowExpr = expr as *mut RowExpr;
        let tupdesc: TupleDesc;
        let mut i: AttrNumber = 1;
        let mut lcc: *mut ListCell;
        let mut lcn: *mut ListCell;

        tupdesc = CreateTemplateTupleDesc(list_length((*rexpr).args));
        Assert!(list_length((*rexpr).args) == list_length((*rexpr).colnames));
        forboth!(lcc, (*rexpr).args, lcn, (*rexpr).colnames, {
            let col: *mut Node = *lfirst(lcc) as *mut Node;
            let colname: *mut c_char = strVal(*lfirst(lcn));

            TupleDescInitEntry(tupdesc, i, colname, exprType(col), exprTypmod(col), 0);
            TupleDescInitEntryCollation(tupdesc, i, exprCollation(col));
            i += 1;
        });
        TupleDescFinalize(tupdesc);

        if !resultTypeId.is_null() {
            *resultTypeId = (*rexpr).row_typeid;
        }
        if !resultTupleDesc.is_null() {
            *resultTupleDesc = BlessTupleDesc(tupdesc);
        }
        return TYPEFUNC_COMPOSITE;
    } else if !expr.is_null()
        && IsA(expr, T_Const)
        && (*(expr as *mut Const)).consttype == RECORDOID as Oid
        && !(*(expr as *mut Const)).constisnull
    {
        /*
         * When EXPLAIN'ing some queries with SEARCH/CYCLE clauses, we may
         * need to resolve field names of a RECORD-type Const.  The datum
         * should contain a typmod that will tell us that.
         */
        let rec: HeapTupleHeader;
        let tupType: Oid;
        let tupTypmod: int32;

        rec = DatumGetHeapTupleHeader((*(expr as *mut Const)).constvalue);
        tupType = HeapTupleHeaderGetTypeId(rec);
        tupTypmod = HeapTupleHeaderGetTypMod(rec);
        if !resultTypeId.is_null() {
            *resultTypeId = tupType;
        }
        if tupType != RECORDOID as Oid || tupTypmod >= 0 {
            /* Should be able to look it up */
            if !resultTupleDesc.is_null() {
                *resultTupleDesc = lookup_rowtype_tupdesc_copy(tupType, tupTypmod);
            }
            return TYPEFUNC_COMPOSITE;
        } else {
            /* This shouldn't really happen ... */
            if !resultTupleDesc.is_null() {
                *resultTupleDesc = null_mut();
            }
            return TYPEFUNC_RECORD;
        }
    } else {
        /* handle as a generic expression; no chance to resolve RECORD */
        let typid: Oid = exprType(expr);
        /* uninitialized in the C; get_type_func_class() sets it */
        let mut base_typid: Oid = 0;

        if !resultTypeId.is_null() {
            *resultTypeId = typid;
        }
        if !resultTupleDesc.is_null() {
            *resultTupleDesc = null_mut();
        }
        result = get_type_func_class(typid, &raw mut base_typid);
        if (result == TYPEFUNC_COMPOSITE || result == TYPEFUNC_COMPOSITE_DOMAIN)
            && !resultTupleDesc.is_null()
        {
            *resultTupleDesc = lookup_rowtype_tupdesc_copy(base_typid, -1);
        }
    }

    result
}

/*
 * get_func_result_type
 *		As above, but work from a function's OID only
 *
 * This will not be able to resolve pure-RECORD results nor polymorphism.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_func_result_type(
    functionId: Oid,
    resultTypeId: *mut Oid,
    resultTupleDesc: *mut TupleDesc,
) -> TypeFuncClass {
    internal_get_result_type(
        functionId,
        null_mut(),
        null_mut(),
        resultTypeId,
        resultTupleDesc,
    )
}

/*
 * internal_get_result_type -- workhorse code implementing all the above
 *
 * funcid must always be supplied.  call_expr and rsinfo can be NULL if not
 * available.  We will return TYPEFUNC_RECORD, and store NULL into
 * *resultTupleDesc, if we cannot deduce the complete result rowtype from
 * the available information.
 */
unsafe fn internal_get_result_type(
    funcid: Oid,
    call_expr: *mut Node,
    rsinfo: *mut ReturnSetInfo,
    resultTypeId: *mut Oid,
    resultTupleDesc: *mut TupleDesc,
) -> TypeFuncClass {
    pg_func!(internal_get_result_type);
    let mut result: TypeFuncClass;
    let tp: HeapTuple;
    let procform: Form_pg_proc;
    let mut rettype: Oid;
    /* uninitialized in the C; get_type_func_class() sets it */
    let mut base_rettype: Oid = 0;
    let tupdesc: TupleDesc;

    /* First fetch the function's pg_proc row to inspect its rettype */
    tp = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for function %u", funcid);
    }
    procform = GETSTRUCT(tp) as Form_pg_proc;

    rettype = (*procform).prorettype;

    /* Check for OUT parameters defining a RECORD result */
    tupdesc = build_function_result_tupdesc_t(tp);
    if !tupdesc.is_null() {
        /*
         * It has OUT parameters, so it's basically like a regular composite
         * type, except we have to be able to resolve any polymorphic OUT
         * parameters.
         */
        if !resultTypeId.is_null() {
            *resultTypeId = rettype;
        }

        if resolve_polymorphic_tupdesc(tupdesc, &raw mut (*procform).proargtypes, call_expr) {
            if (*tupdesc).tdtypeid == RECORDOID as Oid && (*tupdesc).tdtypmod < 0 {
                assign_record_type_typmod(tupdesc);
            }
            if !resultTupleDesc.is_null() {
                *resultTupleDesc = tupdesc;
            }
            result = TYPEFUNC_COMPOSITE;
        } else {
            if !resultTupleDesc.is_null() {
                *resultTupleDesc = null_mut();
            }
            result = TYPEFUNC_RECORD;
        }

        ReleaseSysCache(tp);

        return result;
    }

    /*
     * If scalar polymorphic result, try to resolve it.
     */
    if IsPolymorphicType(rettype) {
        let newrettype: Oid = exprType(call_expr);

        if newrettype == InvalidOid {
            /* this probably should not happen */
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "could not determine actual result type for function \"%s\" declared to return type %s",
                    NameStr(&raw const (*procform).proname),
                    format_type_be(rettype)
                )
            );
        }
        rettype = newrettype;
    }

    if !resultTypeId.is_null() {
        *resultTypeId = rettype;
    }
    if !resultTupleDesc.is_null() {
        *resultTupleDesc = null_mut(); /* default result */
    }

    /* Classify the result type */
    result = get_type_func_class(rettype, &raw mut base_rettype);
    match result {
        TYPEFUNC_COMPOSITE | TYPEFUNC_COMPOSITE_DOMAIN => {
            if !resultTupleDesc.is_null() {
                *resultTupleDesc = lookup_rowtype_tupdesc_copy(base_rettype, -1);
            }
            /* Named composite types can't have any polymorphic columns */
        }
        TYPEFUNC_SCALAR => {}
        TYPEFUNC_RECORD => {
            /* We must get the tupledesc from call context */
            if !rsinfo.is_null()
                && IsA(rsinfo, T_ReturnSetInfo)
                && !(*rsinfo).expectedDesc.is_null()
            {
                result = TYPEFUNC_COMPOSITE;
                if !resultTupleDesc.is_null() {
                    *resultTupleDesc = (*rsinfo).expectedDesc;
                }
                /* Assume no polymorphic columns here, either */
            }
        }
        _ => {}
    }

    ReleaseSysCache(tp);

    result
}

/*
 * get_expr_result_tupdesc
 *		Get a tupdesc describing the result of a composite-valued expression
 *
 * If expression is not composite or rowtype can't be determined, returns NULL
 * if noError is true, else throws error.
 *
 * This is a simpler version of get_expr_result_type() for use when the caller
 * is only interested in determinate rowtype results.  As with that function,
 * beware of using this on the funcexpr of a RTE that has a coldeflist.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_expr_result_tupdesc(expr: *mut Node, noError: bool) -> TupleDesc {
    pg_func!(get_expr_result_tupdesc);
    /* uninitialized in the C; get_expr_result_type() sets it */
    let mut tupleDesc: TupleDesc = null_mut();
    let functypclass: TypeFuncClass;

    functypclass = get_expr_result_type(expr, null_mut(), &raw mut tupleDesc);

    if functypclass == TYPEFUNC_COMPOSITE || functypclass == TYPEFUNC_COMPOSITE_DOMAIN {
        return tupleDesc;
    }

    if !noError {
        let exprTypeId: Oid = exprType(expr);

        if exprTypeId != RECORDOID as Oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("type %s is not composite", format_type_be(exprTypeId))
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("record type has not been registered")
            );
        }
    }

    null_mut()
}

/*
 * Resolve actual type of ANYELEMENT from other polymorphic inputs
 *
 * Note: the error cases here and in the sibling functions below are not
 * really user-facing; they could only occur if the function signature is
 * incorrect or the parser failed to enforce consistency of the actual
 * argument types.  Hence, we don't sweat too much over the error messages.
 */
unsafe fn resolve_anyelement_from_others(actuals: *mut polymorphic_actuals) {
    pg_func!(resolve_anyelement_from_others);
    if OidIsValid((*actuals).anyarray_type) {
        /* Use the element type corresponding to actual type */
        let array_base_type: Oid = getBaseType((*actuals).anyarray_type);
        let array_typelem: Oid = get_element_type(array_base_type);

        if !OidIsValid(array_typelem) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "argument declared %s is not an array but type %s",
                    c"anyarray".as_ptr(),
                    format_type_be(array_base_type)
                )
            );
        }
        (*actuals).anyelement_type = array_typelem;
    } else if OidIsValid((*actuals).anyrange_type) {
        /* Use the element type corresponding to actual type */
        let range_base_type: Oid = getBaseType((*actuals).anyrange_type);
        let range_typelem: Oid = get_range_subtype(range_base_type);

        if !OidIsValid(range_typelem) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "argument declared %s is not a range type but type %s",
                    c"anyrange".as_ptr(),
                    format_type_be(range_base_type)
                )
            );
        }
        (*actuals).anyelement_type = range_typelem;
    } else if OidIsValid((*actuals).anymultirange_type) {
        /* Use the element type based on the multirange type */
        let multirange_base_type: Oid;
        let multirange_typelem: Oid;
        let range_base_type: Oid;
        let range_typelem: Oid;

        multirange_base_type = getBaseType((*actuals).anymultirange_type);
        multirange_typelem = get_multirange_range(multirange_base_type);
        if !OidIsValid(multirange_typelem) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "argument declared %s is not a multirange type but type %s",
                    c"anymultirange".as_ptr(),
                    format_type_be(multirange_base_type)
                )
            );
        }

        range_base_type = getBaseType(multirange_typelem);
        range_typelem = get_range_subtype(range_base_type);

        if !OidIsValid(range_typelem) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "argument declared %s does not contain a range type but type %s",
                    c"anymultirange".as_ptr(),
                    format_type_be(range_base_type)
                )
            );
        }
        (*actuals).anyelement_type = range_typelem;
    } else {
        elog!(ERROR, "could not determine polymorphic type");
    }
}

/*
 * Resolve actual type of ANYARRAY from other polymorphic inputs
 */
unsafe fn resolve_anyarray_from_others(actuals: *mut polymorphic_actuals) {
    pg_func!(resolve_anyarray_from_others);
    /* If we don't know ANYELEMENT, resolve that first */
    if !OidIsValid((*actuals).anyelement_type) {
        resolve_anyelement_from_others(actuals);
    }

    if OidIsValid((*actuals).anyelement_type) {
        /* Use the array type corresponding to actual type */
        let array_typeid: Oid = get_array_type((*actuals).anyelement_type);

        if !OidIsValid(array_typeid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "could not find array type for data type %s",
                    format_type_be((*actuals).anyelement_type)
                )
            );
        }
        (*actuals).anyarray_type = array_typeid;
    } else {
        elog!(ERROR, "could not determine polymorphic type");
    }
}

/*
 * Resolve actual type of ANYRANGE from other polymorphic inputs
 */
unsafe fn resolve_anyrange_from_others(actuals: *mut polymorphic_actuals) {
    pg_func!(resolve_anyrange_from_others);
    /*
     * We can't deduce a range type from other polymorphic array or base
     * types, because there may be multiple range types with the same subtype,
     * but we can deduce it from a polymorphic multirange type.
     */
    if OidIsValid((*actuals).anymultirange_type) {
        /* Use the element type based on the multirange type */
        let multirange_base_type: Oid = getBaseType((*actuals).anymultirange_type);
        let multirange_typelem: Oid = get_multirange_range(multirange_base_type);

        if !OidIsValid(multirange_typelem) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "argument declared %s is not a multirange type but type %s",
                    c"anymultirange".as_ptr(),
                    format_type_be(multirange_base_type)
                )
            );
        }
        (*actuals).anyrange_type = multirange_typelem;
    } else {
        elog!(ERROR, "could not determine polymorphic type");
    }
}

/*
 * Resolve actual type of ANYMULTIRANGE from other polymorphic inputs
 */
unsafe fn resolve_anymultirange_from_others(actuals: *mut polymorphic_actuals) {
    pg_func!(resolve_anymultirange_from_others);
    /*
     * We can't deduce a multirange type from polymorphic array or base types,
     * because there may be multiple range types with the same subtype, but we
     * can deduce it from a polymorphic range type.
     */
    if OidIsValid((*actuals).anyrange_type) {
        let range_base_type: Oid = getBaseType((*actuals).anyrange_type);
        let multirange_typeid: Oid = get_range_multirange(range_base_type);

        if !OidIsValid(multirange_typeid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "could not find multirange type for data type %s",
                    format_type_be((*actuals).anyrange_type)
                )
            );
        }
        (*actuals).anymultirange_type = multirange_typeid;
    } else {
        elog!(ERROR, "could not determine polymorphic type");
    }
}

/*
 * Given the result tuple descriptor for a function with OUT parameters,
 * replace any polymorphic column types (ANYELEMENT etc) in the tupdesc
 * with concrete data types deduced from the input arguments.
 * declared_args is an oidvector of the function's declared input arg types
 * (showing which are polymorphic), and call_expr is the call expression.
 *
 * Returns true if able to deduce all types, false if necessary information
 * is not provided (call_expr is NULL or arg types aren't identifiable).
 */
unsafe fn resolve_polymorphic_tupdesc(
    tupdesc: TupleDesc,
    declared_args: *mut oidvector,
    call_expr: *mut Node,
) -> bool {
    let natts: c_int = (*tupdesc).natts;
    let nargs: c_int = (*declared_args).dim1;
    let mut have_polymorphic_result: bool = false;
    let mut have_anyelement_result: bool = false;
    let mut have_anyarray_result: bool = false;
    let mut have_anyrange_result: bool = false;
    let mut have_anymultirange_result: bool = false;
    let mut have_anycompatible_result: bool = false;
    let mut have_anycompatible_array_result: bool = false;
    let mut have_anycompatible_range_result: bool = false;
    let mut have_anycompatible_multirange_result: bool = false;
    /* uninitialized in the C; zeroed by memset below */
    let mut poly_actuals: polymorphic_actuals = zeroed();
    /* uninitialized in the C; zeroed by memset below */
    let mut anyc_actuals: polymorphic_actuals = zeroed();
    let mut anycollation: Oid = InvalidOid;
    let mut anycompatcollation: Oid = InvalidOid;
    let mut i: c_int;

    /* See if there are any polymorphic outputs; quick out if not */
    i = 0;
    while i < natts {
        match (*TupleDescAttr(tupdesc, i)).atttypid {
            t if t == ANYELEMENTOID as Oid
                || t == ANYNONARRAYOID as Oid
                || t == ANYENUMOID as Oid =>
            {
                have_polymorphic_result = true;
                have_anyelement_result = true;
            }
            t if t == ANYARRAYOID as Oid => {
                have_polymorphic_result = true;
                have_anyarray_result = true;
            }
            t if t == ANYRANGEOID as Oid => {
                have_polymorphic_result = true;
                have_anyrange_result = true;
            }
            t if t == ANYMULTIRANGEOID as Oid => {
                have_polymorphic_result = true;
                have_anymultirange_result = true;
            }
            t if t == ANYCOMPATIBLEOID as Oid || t == ANYCOMPATIBLENONARRAYOID as Oid => {
                have_polymorphic_result = true;
                have_anycompatible_result = true;
            }
            t if t == ANYCOMPATIBLEARRAYOID as Oid => {
                have_polymorphic_result = true;
                have_anycompatible_array_result = true;
            }
            t if t == ANYCOMPATIBLERANGEOID as Oid => {
                have_polymorphic_result = true;
                have_anycompatible_range_result = true;
            }
            t if t == ANYCOMPATIBLEMULTIRANGEOID as Oid => {
                have_polymorphic_result = true;
                have_anycompatible_multirange_result = true;
            }
            _ => {}
        }
        i += 1;
    }
    if !have_polymorphic_result {
        return true;
    }

    /*
     * Otherwise, extract actual datatype(s) from input arguments.  (We assume
     * the parser already validated consistency of the arguments.  Also, for
     * the ANYCOMPATIBLE pseudotype family, we expect that all matching
     * arguments were coerced to the selected common supertype, so that it
     * doesn't matter which one's exposed type we look at.)
     */
    if call_expr.is_null() {
        return false; /* no hope */
    }

    memset(
        &raw mut poly_actuals as *mut c_void,
        0,
        size_of::<polymorphic_actuals>(),
    );
    memset(
        &raw mut anyc_actuals as *mut c_void,
        0,
        size_of::<polymorphic_actuals>(),
    );

    i = 0;
    while i < nargs {
        match *(*declared_args).values.as_ptr().offset(i as isize) {
            t if t == ANYELEMENTOID as Oid
                || t == ANYNONARRAYOID as Oid
                || t == ANYENUMOID as Oid =>
            {
                if !OidIsValid(poly_actuals.anyelement_type) {
                    poly_actuals.anyelement_type = get_call_expr_argtype(call_expr, i);
                    if !OidIsValid(poly_actuals.anyelement_type) {
                        return false;
                    }
                }
            }
            t if t == ANYARRAYOID as Oid => {
                if !OidIsValid(poly_actuals.anyarray_type) {
                    poly_actuals.anyarray_type = get_call_expr_argtype(call_expr, i);
                    if !OidIsValid(poly_actuals.anyarray_type) {
                        return false;
                    }
                }
            }
            t if t == ANYRANGEOID as Oid => {
                if !OidIsValid(poly_actuals.anyrange_type) {
                    poly_actuals.anyrange_type = get_call_expr_argtype(call_expr, i);
                    if !OidIsValid(poly_actuals.anyrange_type) {
                        return false;
                    }
                }
            }
            t if t == ANYMULTIRANGEOID as Oid => {
                if !OidIsValid(poly_actuals.anymultirange_type) {
                    poly_actuals.anymultirange_type = get_call_expr_argtype(call_expr, i);
                    if !OidIsValid(poly_actuals.anymultirange_type) {
                        return false;
                    }
                }
            }
            t if t == ANYCOMPATIBLEOID as Oid || t == ANYCOMPATIBLENONARRAYOID as Oid => {
                if !OidIsValid(anyc_actuals.anyelement_type) {
                    anyc_actuals.anyelement_type = get_call_expr_argtype(call_expr, i);
                    if !OidIsValid(anyc_actuals.anyelement_type) {
                        return false;
                    }
                }
            }
            t if t == ANYCOMPATIBLEARRAYOID as Oid => {
                if !OidIsValid(anyc_actuals.anyarray_type) {
                    anyc_actuals.anyarray_type = get_call_expr_argtype(call_expr, i);
                    if !OidIsValid(anyc_actuals.anyarray_type) {
                        return false;
                    }
                }
            }
            t if t == ANYCOMPATIBLERANGEOID as Oid => {
                if !OidIsValid(anyc_actuals.anyrange_type) {
                    anyc_actuals.anyrange_type = get_call_expr_argtype(call_expr, i);
                    if !OidIsValid(anyc_actuals.anyrange_type) {
                        return false;
                    }
                }
            }
            t if t == ANYCOMPATIBLEMULTIRANGEOID as Oid => {
                if !OidIsValid(anyc_actuals.anymultirange_type) {
                    anyc_actuals.anymultirange_type = get_call_expr_argtype(call_expr, i);
                    if !OidIsValid(anyc_actuals.anymultirange_type) {
                        return false;
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }

    /* If needed, deduce one polymorphic type from others */
    if have_anyelement_result && !OidIsValid(poly_actuals.anyelement_type) {
        resolve_anyelement_from_others(&raw mut poly_actuals);
    }

    if have_anyarray_result && !OidIsValid(poly_actuals.anyarray_type) {
        resolve_anyarray_from_others(&raw mut poly_actuals);
    }

    if have_anyrange_result && !OidIsValid(poly_actuals.anyrange_type) {
        resolve_anyrange_from_others(&raw mut poly_actuals);
    }

    if have_anymultirange_result && !OidIsValid(poly_actuals.anymultirange_type) {
        resolve_anymultirange_from_others(&raw mut poly_actuals);
    }

    if have_anycompatible_result && !OidIsValid(anyc_actuals.anyelement_type) {
        resolve_anyelement_from_others(&raw mut anyc_actuals);
    }

    if have_anycompatible_array_result && !OidIsValid(anyc_actuals.anyarray_type) {
        resolve_anyarray_from_others(&raw mut anyc_actuals);
    }

    if have_anycompatible_range_result && !OidIsValid(anyc_actuals.anyrange_type) {
        resolve_anyrange_from_others(&raw mut anyc_actuals);
    }

    if have_anycompatible_multirange_result && !OidIsValid(anyc_actuals.anymultirange_type) {
        resolve_anymultirange_from_others(&raw mut anyc_actuals);
    }

    /*
     * Identify the collation to use for polymorphic OUT parameters. (It'll
     * necessarily be the same for both anyelement and anyarray, likewise for
     * anycompatible and anycompatiblearray.)  Note that range types are not
     * collatable, so any possible internal collation of a range type is not
     * considered here.
     */
    if OidIsValid(poly_actuals.anyelement_type) {
        anycollation = get_typcollation(poly_actuals.anyelement_type);
    } else if OidIsValid(poly_actuals.anyarray_type) {
        anycollation = get_typcollation(poly_actuals.anyarray_type);
    }

    if OidIsValid(anyc_actuals.anyelement_type) {
        anycompatcollation = get_typcollation(anyc_actuals.anyelement_type);
    } else if OidIsValid(anyc_actuals.anyarray_type) {
        anycompatcollation = get_typcollation(anyc_actuals.anyarray_type);
    }

    if OidIsValid(anycollation) || OidIsValid(anycompatcollation) {
        /*
         * The types are collatable, so consider whether to use a nondefault
         * collation.  We do so if we can identify the input collation used
         * for the function.
         */
        let inputcollation: Oid = exprInputCollation(call_expr);

        if OidIsValid(inputcollation) {
            if OidIsValid(anycollation) {
                anycollation = inputcollation;
            }
            if OidIsValid(anycompatcollation) {
                anycompatcollation = inputcollation;
            }
        }
    }

    /* And finally replace the tuple column types as needed */
    i = 0;
    while i < natts {
        let att: Form_pg_attribute = TupleDescAttr(tupdesc, i);

        match (*att).atttypid {
            t if t == ANYELEMENTOID as Oid
                || t == ANYNONARRAYOID as Oid
                || t == ANYENUMOID as Oid =>
            {
                TupleDescInitEntry(
                    tupdesc,
                    (i + 1) as AttrNumber,
                    NameStr(&raw const (*att).attname),
                    poly_actuals.anyelement_type,
                    -1,
                    0,
                );
                TupleDescInitEntryCollation(tupdesc, (i + 1) as AttrNumber, anycollation);
            }
            t if t == ANYARRAYOID as Oid => {
                TupleDescInitEntry(
                    tupdesc,
                    (i + 1) as AttrNumber,
                    NameStr(&raw const (*att).attname),
                    poly_actuals.anyarray_type,
                    -1,
                    0,
                );
                TupleDescInitEntryCollation(tupdesc, (i + 1) as AttrNumber, anycollation);
            }
            t if t == ANYRANGEOID as Oid => {
                TupleDescInitEntry(
                    tupdesc,
                    (i + 1) as AttrNumber,
                    NameStr(&raw const (*att).attname),
                    poly_actuals.anyrange_type,
                    -1,
                    0,
                );
                /* no collation should be attached to a range type */
            }
            t if t == ANYMULTIRANGEOID as Oid => {
                TupleDescInitEntry(
                    tupdesc,
                    (i + 1) as AttrNumber,
                    NameStr(&raw const (*att).attname),
                    poly_actuals.anymultirange_type,
                    -1,
                    0,
                );
                /* no collation should be attached to a multirange type */
            }
            t if t == ANYCOMPATIBLEOID as Oid || t == ANYCOMPATIBLENONARRAYOID as Oid => {
                TupleDescInitEntry(
                    tupdesc,
                    (i + 1) as AttrNumber,
                    NameStr(&raw const (*att).attname),
                    anyc_actuals.anyelement_type,
                    -1,
                    0,
                );
                TupleDescInitEntryCollation(tupdesc, (i + 1) as AttrNumber, anycompatcollation);
            }
            t if t == ANYCOMPATIBLEARRAYOID as Oid => {
                TupleDescInitEntry(
                    tupdesc,
                    (i + 1) as AttrNumber,
                    NameStr(&raw const (*att).attname),
                    anyc_actuals.anyarray_type,
                    -1,
                    0,
                );
                TupleDescInitEntryCollation(tupdesc, (i + 1) as AttrNumber, anycompatcollation);
            }
            t if t == ANYCOMPATIBLERANGEOID as Oid => {
                TupleDescInitEntry(
                    tupdesc,
                    (i + 1) as AttrNumber,
                    NameStr(&raw const (*att).attname),
                    anyc_actuals.anyrange_type,
                    -1,
                    0,
                );
                /* no collation should be attached to a range type */
            }
            t if t == ANYCOMPATIBLEMULTIRANGEOID as Oid => {
                TupleDescInitEntry(
                    tupdesc,
                    (i + 1) as AttrNumber,
                    NameStr(&raw const (*att).attname),
                    anyc_actuals.anymultirange_type,
                    -1,
                    0,
                );
                /* no collation should be attached to a multirange type */
            }
            _ => {}
        }
        i += 1;
    }

    TupleDescFinalize(tupdesc);
    true
}

/*
 * Given the declared argument types and modes for a function, replace any
 * polymorphic types (ANYELEMENT etc) in argtypes[] with concrete data types
 * deduced from the input arguments found in call_expr.
 *
 * Returns true if able to deduce all types, false if necessary information
 * is not provided (call_expr is NULL or arg types aren't identifiable).
 *
 * This is the same logic as resolve_polymorphic_tupdesc, but with a different
 * argument representation, and slightly different output responsibilities.
 *
 * argmodes may be NULL, in which case all arguments are assumed to be IN mode.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn resolve_polymorphic_argtypes(
    numargs: c_int,
    argtypes: *mut Oid,
    argmodes: *mut c_char,
    call_expr: *mut Node,
) -> bool {
    let mut have_polymorphic_result: bool = false;
    let mut have_anyelement_result: bool = false;
    let mut have_anyarray_result: bool = false;
    let mut have_anyrange_result: bool = false;
    let mut have_anymultirange_result: bool = false;
    let mut have_anycompatible_result: bool = false;
    let mut have_anycompatible_array_result: bool = false;
    let mut have_anycompatible_range_result: bool = false;
    let mut have_anycompatible_multirange_result: bool = false;
    /* uninitialized in the C; zeroed by memset below */
    let mut poly_actuals: polymorphic_actuals = zeroed();
    /* uninitialized in the C; zeroed by memset below */
    let mut anyc_actuals: polymorphic_actuals = zeroed();
    let mut inargno: c_int;
    let mut i: c_int;

    /*
     * First pass: resolve polymorphic inputs, check for outputs.  As in
     * resolve_polymorphic_tupdesc, we rely on the parser to have enforced
     * type consistency and coerced ANYCOMPATIBLE args to a common supertype.
     */
    memset(
        &raw mut poly_actuals as *mut c_void,
        0,
        size_of::<polymorphic_actuals>(),
    );
    memset(
        &raw mut anyc_actuals as *mut c_void,
        0,
        size_of::<polymorphic_actuals>(),
    );
    inargno = 0;
    i = 0;
    while i < numargs {
        let argmode: c_char = if !argmodes.is_null() {
            *argmodes.offset(i as isize)
        } else {
            PROARGMODE_IN as c_char
        };
        let argtype: *mut Oid = argtypes.offset(i as isize);

        match *argtype {
            t if t == ANYELEMENTOID as Oid
                || t == ANYNONARRAYOID as Oid
                || t == ANYENUMOID as Oid =>
            {
                if argmode == PROARGMODE_OUT as c_char || argmode == PROARGMODE_TABLE as c_char {
                    have_polymorphic_result = true;
                    have_anyelement_result = true;
                } else {
                    if !OidIsValid(poly_actuals.anyelement_type) {
                        poly_actuals.anyelement_type = get_call_expr_argtype(call_expr, inargno);
                        if !OidIsValid(poly_actuals.anyelement_type) {
                            return false;
                        }
                    }
                    *argtype = poly_actuals.anyelement_type;
                }
            }
            t if t == ANYARRAYOID as Oid => {
                if argmode == PROARGMODE_OUT as c_char || argmode == PROARGMODE_TABLE as c_char {
                    have_polymorphic_result = true;
                    have_anyarray_result = true;
                } else {
                    if !OidIsValid(poly_actuals.anyarray_type) {
                        poly_actuals.anyarray_type = get_call_expr_argtype(call_expr, inargno);
                        if !OidIsValid(poly_actuals.anyarray_type) {
                            return false;
                        }
                    }
                    *argtype = poly_actuals.anyarray_type;
                }
            }
            t if t == ANYRANGEOID as Oid => {
                if argmode == PROARGMODE_OUT as c_char || argmode == PROARGMODE_TABLE as c_char {
                    have_polymorphic_result = true;
                    have_anyrange_result = true;
                } else {
                    if !OidIsValid(poly_actuals.anyrange_type) {
                        poly_actuals.anyrange_type = get_call_expr_argtype(call_expr, inargno);
                        if !OidIsValid(poly_actuals.anyrange_type) {
                            return false;
                        }
                    }
                    *argtype = poly_actuals.anyrange_type;
                }
            }
            t if t == ANYMULTIRANGEOID as Oid => {
                if argmode == PROARGMODE_OUT as c_char || argmode == PROARGMODE_TABLE as c_char {
                    have_polymorphic_result = true;
                    have_anymultirange_result = true;
                } else {
                    if !OidIsValid(poly_actuals.anymultirange_type) {
                        poly_actuals.anymultirange_type = get_call_expr_argtype(call_expr, inargno);
                        if !OidIsValid(poly_actuals.anymultirange_type) {
                            return false;
                        }
                    }
                    *argtype = poly_actuals.anymultirange_type;
                }
            }
            t if t == ANYCOMPATIBLEOID as Oid || t == ANYCOMPATIBLENONARRAYOID as Oid => {
                if argmode == PROARGMODE_OUT as c_char || argmode == PROARGMODE_TABLE as c_char {
                    have_polymorphic_result = true;
                    have_anycompatible_result = true;
                } else {
                    if !OidIsValid(anyc_actuals.anyelement_type) {
                        anyc_actuals.anyelement_type = get_call_expr_argtype(call_expr, inargno);
                        if !OidIsValid(anyc_actuals.anyelement_type) {
                            return false;
                        }
                    }
                    *argtype = anyc_actuals.anyelement_type;
                }
            }
            t if t == ANYCOMPATIBLEARRAYOID as Oid => {
                if argmode == PROARGMODE_OUT as c_char || argmode == PROARGMODE_TABLE as c_char {
                    have_polymorphic_result = true;
                    have_anycompatible_array_result = true;
                } else {
                    if !OidIsValid(anyc_actuals.anyarray_type) {
                        anyc_actuals.anyarray_type = get_call_expr_argtype(call_expr, inargno);
                        if !OidIsValid(anyc_actuals.anyarray_type) {
                            return false;
                        }
                    }
                    *argtype = anyc_actuals.anyarray_type;
                }
            }
            t if t == ANYCOMPATIBLERANGEOID as Oid => {
                if argmode == PROARGMODE_OUT as c_char || argmode == PROARGMODE_TABLE as c_char {
                    have_polymorphic_result = true;
                    have_anycompatible_range_result = true;
                } else {
                    if !OidIsValid(anyc_actuals.anyrange_type) {
                        anyc_actuals.anyrange_type = get_call_expr_argtype(call_expr, inargno);
                        if !OidIsValid(anyc_actuals.anyrange_type) {
                            return false;
                        }
                    }
                    *argtype = anyc_actuals.anyrange_type;
                }
            }
            t if t == ANYCOMPATIBLEMULTIRANGEOID as Oid => {
                if argmode == PROARGMODE_OUT as c_char || argmode == PROARGMODE_TABLE as c_char {
                    have_polymorphic_result = true;
                    have_anycompatible_multirange_result = true;
                } else {
                    if !OidIsValid(anyc_actuals.anymultirange_type) {
                        anyc_actuals.anymultirange_type = get_call_expr_argtype(call_expr, inargno);
                        if !OidIsValid(anyc_actuals.anymultirange_type) {
                            return false;
                        }
                    }
                    *argtype = anyc_actuals.anymultirange_type;
                }
            }
            _ => {}
        }
        if argmode != PROARGMODE_OUT as c_char && argmode != PROARGMODE_TABLE as c_char {
            inargno += 1;
        }
        i += 1;
    }

    /* Done? */
    if !have_polymorphic_result {
        return true;
    }

    /* If needed, deduce one polymorphic type from others */
    if have_anyelement_result && !OidIsValid(poly_actuals.anyelement_type) {
        resolve_anyelement_from_others(&raw mut poly_actuals);
    }

    if have_anyarray_result && !OidIsValid(poly_actuals.anyarray_type) {
        resolve_anyarray_from_others(&raw mut poly_actuals);
    }

    if have_anyrange_result && !OidIsValid(poly_actuals.anyrange_type) {
        resolve_anyrange_from_others(&raw mut poly_actuals);
    }

    if have_anymultirange_result && !OidIsValid(poly_actuals.anymultirange_type) {
        resolve_anymultirange_from_others(&raw mut poly_actuals);
    }

    if have_anycompatible_result && !OidIsValid(anyc_actuals.anyelement_type) {
        resolve_anyelement_from_others(&raw mut anyc_actuals);
    }

    if have_anycompatible_array_result && !OidIsValid(anyc_actuals.anyarray_type) {
        resolve_anyarray_from_others(&raw mut anyc_actuals);
    }

    if have_anycompatible_range_result && !OidIsValid(anyc_actuals.anyrange_type) {
        resolve_anyrange_from_others(&raw mut anyc_actuals);
    }

    if have_anycompatible_multirange_result && !OidIsValid(anyc_actuals.anymultirange_type) {
        resolve_anymultirange_from_others(&raw mut anyc_actuals);
    }

    /* And finally replace the output column types as needed */
    i = 0;
    while i < numargs {
        let argtype: *mut Oid = argtypes.offset(i as isize);

        match *argtype {
            t if t == ANYELEMENTOID as Oid
                || t == ANYNONARRAYOID as Oid
                || t == ANYENUMOID as Oid =>
            {
                *argtype = poly_actuals.anyelement_type;
            }
            t if t == ANYARRAYOID as Oid => {
                *argtype = poly_actuals.anyarray_type;
            }
            t if t == ANYRANGEOID as Oid => {
                *argtype = poly_actuals.anyrange_type;
            }
            t if t == ANYMULTIRANGEOID as Oid => {
                *argtype = poly_actuals.anymultirange_type;
            }
            t if t == ANYCOMPATIBLEOID as Oid || t == ANYCOMPATIBLENONARRAYOID as Oid => {
                *argtype = anyc_actuals.anyelement_type;
            }
            t if t == ANYCOMPATIBLEARRAYOID as Oid => {
                *argtype = anyc_actuals.anyarray_type;
            }
            t if t == ANYCOMPATIBLERANGEOID as Oid => {
                *argtype = anyc_actuals.anyrange_type;
            }
            t if t == ANYCOMPATIBLEMULTIRANGEOID as Oid => {
                *argtype = anyc_actuals.anymultirange_type;
            }
            _ => {}
        }
        i += 1;
    }

    true
}

/*
 * get_type_func_class
 *		Given the type OID, obtain its TYPEFUNC classification.
 *		Also, if it's a domain, return the base type OID.
 *
 * This is intended to centralize a bunch of formerly ad-hoc code for
 * classifying types.  The categories used here are useful for deciding
 * how to handle functions returning the datatype.
 */
unsafe fn get_type_func_class(mut typid: Oid, base_typeid: *mut Oid) -> TypeFuncClass {
    *base_typeid = typid;

    match get_typtype(typid) {
        t if t == TYPTYPE_COMPOSITE as c_char => return TYPEFUNC_COMPOSITE,
        t if t == TYPTYPE_BASE as c_char
            || t == TYPTYPE_ENUM as c_char
            || t == TYPTYPE_RANGE as c_char
            || t == TYPTYPE_MULTIRANGE as c_char =>
        {
            return TYPEFUNC_SCALAR;
        }
        t if t == TYPTYPE_DOMAIN as c_char => {
            typid = getBaseType(typid);
            *base_typeid = typid;
            if get_typtype(typid) == TYPTYPE_COMPOSITE as c_char {
                return TYPEFUNC_COMPOSITE_DOMAIN;
            } else {
                /* domain base type can't be a pseudotype */
                return TYPEFUNC_SCALAR;
            }
        }
        t if t == TYPTYPE_PSEUDO as c_char => {
            if typid == RECORDOID as Oid {
                return TYPEFUNC_RECORD;
            }

            /*
             * We treat VOID and CSTRING as legitimate scalar datatypes,
             * mostly for the convenience of the JDBC driver (which wants to
             * be able to do "SELECT * FROM foo()" for all legitimately
             * user-callable functions).
             */
            if typid == VOIDOID as Oid || typid == CSTRINGOID as Oid {
                return TYPEFUNC_SCALAR;
            }
            return TYPEFUNC_OTHER;
        }
        _ => {}
    }
    /* shouldn't get here, probably */
    TYPEFUNC_OTHER
}

/*
 * get_func_arg_info
 *
 * Fetch info about the argument types, names, and IN/OUT modes from the
 * pg_proc tuple.  Return value is the total number of arguments.
 * Other results are palloc'd.  *p_argtypes is always filled in, but
 * *p_argnames and *p_argmodes will be set NULL in the default cases
 * (no names, and all IN arguments, respectively).
 *
 * If there are both named and unnamed arguments, p_argnames[] will
 * contain empty strings (not NULLs) for the unnamed ones.
 *
 * Note that this function simply fetches what is in the pg_proc tuple;
 * it doesn't do any interpretation of polymorphic types.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_func_arg_info(
    procTup: HeapTuple,
    p_argtypes: *mut *mut Oid,
    p_argnames: *mut *mut *mut c_char,
    p_argmodes: *mut *mut c_char,
) -> c_int {
    pg_func!(get_func_arg_info);
    let procStruct: Form_pg_proc = GETSTRUCT(procTup) as Form_pg_proc;
    let proallargtypes: Datum;
    let proargmodes: Datum;
    let proargnames: Datum;
    let mut isNull: bool = false;
    let mut arr: *mut ArrayType;
    let numargs: c_int;
    /* uninitialized in the C; deconstruct_array_builtin() sets it */
    let mut elems: *mut Datum = null_mut();
    /* uninitialized in the C; deconstruct_array_builtin() sets it */
    let mut nelems: c_int = 0;
    let mut i: c_int;

    /* First discover the total number of parameters and get their types */
    proallargtypes = SysCacheGetAttr(
        PROCOID,
        procTup,
        Anum_pg_proc_proallargtypes as AttrNumber,
        &raw mut isNull,
    );
    if !isNull {
        /*
         * We expect the arrays to be 1-D arrays of the right types; verify
         * that.  For the OID and char arrays, we don't need to use
         * deconstruct_array() since the array data is just going to look like
         * a C array of values.
         */
        arr = DatumGetArrayTypeP(proallargtypes); /* ensure not toasted */
        numargs = *ARR_DIMS(arr);
        if ARR_NDIM(arr) != 1
            || numargs < 0
            || ARR_HASNULL(arr)
            || ARR_ELEMTYPE(arr) != OIDOID as Oid
        {
            elog!(
                ERROR,
                "proallargtypes is not a 1-D Oid array or it contains nulls"
            );
        }
        Assert!(numargs >= (*procStruct).pronargs as c_int);
        *p_argtypes = palloc_array::<Oid>(numargs as Size);
        memcpy(
            *p_argtypes as *mut c_void,
            ARR_DATA_PTR(arr) as *const c_void,
            (numargs as Size).wrapping_mul(size_of::<Oid>()),
        );
    } else {
        /* If no proallargtypes, use proargtypes */
        numargs = (*procStruct).proargtypes.dim1;
        Assert!(numargs == (*procStruct).pronargs as c_int);
        *p_argtypes = palloc_array::<Oid>(numargs as Size);
        memcpy(
            *p_argtypes as *mut c_void,
            (*procStruct).proargtypes.values.as_ptr() as *const c_void,
            (numargs as Size).wrapping_mul(size_of::<Oid>()),
        );
    }

    /* Get argument names, if available */
    proargnames = SysCacheGetAttr(
        PROCOID,
        procTup,
        Anum_pg_proc_proargnames as AttrNumber,
        &raw mut isNull,
    );
    if isNull {
        *p_argnames = null_mut();
    } else {
        deconstruct_array_builtin(
            DatumGetArrayTypeP(proargnames),
            TEXTOID as Oid,
            &raw mut elems,
            null_mut(),
            &raw mut nelems,
        );
        if nelems != numargs {
            /* should not happen */
            elog!(
                ERROR,
                "proargnames must have the same number of elements as the function has arguments"
            );
        }
        *p_argnames = palloc_array::<*mut c_char>(numargs as Size);
        i = 0;
        while i < numargs {
            *(*p_argnames).offset(i as isize) = TextDatumGetCString(*elems.offset(i as isize));
            i += 1;
        }
    }

    /* Get argument modes, if available */
    proargmodes = SysCacheGetAttr(
        PROCOID,
        procTup,
        Anum_pg_proc_proargmodes as AttrNumber,
        &raw mut isNull,
    );
    if isNull {
        *p_argmodes = null_mut();
    } else {
        arr = DatumGetArrayTypeP(proargmodes); /* ensure not toasted */
        if ARR_NDIM(arr) != 1
            || *ARR_DIMS(arr) != numargs
            || ARR_HASNULL(arr)
            || ARR_ELEMTYPE(arr) != CHAROID as Oid
        {
            elog!(
                ERROR,
                "proargmodes is not a 1-D char array of length %d or it contains nulls",
                numargs
            );
        }
        *p_argmodes = palloc((numargs as Size).wrapping_mul(size_of::<c_char>())) as *mut c_char;
        memcpy(
            *p_argmodes as *mut c_void,
            ARR_DATA_PTR(arr) as *const c_void,
            (numargs as Size).wrapping_mul(size_of::<c_char>()),
        );
    }

    numargs
}

/*
 * get_func_trftypes
 *
 * Returns the number of transformed types used by the function.
 * If there are any, a palloc'd array of the type OIDs is returned
 * into *p_trftypes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_func_trftypes(procTup: HeapTuple, p_trftypes: *mut *mut Oid) -> c_int {
    pg_func!(get_func_trftypes);
    let protrftypes: Datum;
    let arr: *mut ArrayType;
    let nelems: c_int;
    let mut isNull: bool = false;

    protrftypes = SysCacheGetAttr(
        PROCOID,
        procTup,
        Anum_pg_proc_protrftypes as AttrNumber,
        &raw mut isNull,
    );
    if !isNull {
        /*
         * We expect the arrays to be 1-D arrays of the right types; verify
         * that.  For the OID and char arrays, we don't need to use
         * deconstruct_array() since the array data is just going to look like
         * a C array of values.
         */
        arr = DatumGetArrayTypeP(protrftypes); /* ensure not toasted */
        nelems = *ARR_DIMS(arr);
        if ARR_NDIM(arr) != 1
            || nelems < 0
            || ARR_HASNULL(arr)
            || ARR_ELEMTYPE(arr) != OIDOID as Oid
        {
            elog!(
                ERROR,
                "protrftypes is not a 1-D Oid array or it contains nulls"
            );
        }
        *p_trftypes = palloc_array::<Oid>(nelems as Size);
        memcpy(
            *p_trftypes as *mut c_void,
            ARR_DATA_PTR(arr) as *const c_void,
            (nelems as Size).wrapping_mul(size_of::<Oid>()),
        );

        nelems
    } else {
        0
    }
}

/*
 * get_func_input_arg_names
 *
 * Extract the names of input arguments only, given a function's
 * proargnames and proargmodes entries in Datum form.
 *
 * Returns the number of input arguments, which is the length of the
 * palloc'd array returned to *arg_names.  Entries for unnamed args
 * are set to NULL (note the inconsistency with get_func_arg_info!).
 * You don't get anything if proargnames is NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_func_input_arg_names(
    proargnames: Datum,
    proargmodes: Datum,
    arg_names: *mut *mut *mut c_char,
) -> c_int {
    pg_func!(get_func_input_arg_names);
    let mut arr: *mut ArrayType;
    /* uninitialized in the C; deconstruct_array_builtin() sets it */
    let mut numargs: c_int = 0;
    /* uninitialized in the C; deconstruct_array_builtin() sets it */
    let mut argnames: *mut Datum = null_mut();
    let argmodes: *mut c_char;
    let inargnames: *mut *mut c_char;
    let mut numinargs: c_int;
    let mut i: c_int;

    /* Do nothing if null proargnames */
    if proargnames == PointerGetDatum(null_mut::<c_void>()) {
        *arg_names = null_mut();
        return 0;
    }

    /*
     * We expect the arrays to be 1-D arrays of the right types; verify that.
     * For proargmodes, we don't need to use deconstruct_array() since the
     * array data is just going to look like a C array of values.
     */
    arr = DatumGetArrayTypeP(proargnames); /* ensure not toasted */
    if ARR_NDIM(arr) != 1 || ARR_HASNULL(arr) || ARR_ELEMTYPE(arr) != TEXTOID as Oid {
        elog!(
            ERROR,
            "proargnames is not a 1-D text array or it contains nulls"
        );
    }
    deconstruct_array_builtin(
        arr,
        TEXTOID as Oid,
        &raw mut argnames,
        null_mut(),
        &raw mut numargs,
    );
    if proargmodes != PointerGetDatum(null_mut::<c_void>()) {
        arr = DatumGetArrayTypeP(proargmodes); /* ensure not toasted */
        if ARR_NDIM(arr) != 1
            || *ARR_DIMS(arr) != numargs
            || ARR_HASNULL(arr)
            || ARR_ELEMTYPE(arr) != CHAROID as Oid
        {
            elog!(
                ERROR,
                "proargmodes is not a 1-D char array of length %d or it contains nulls",
                numargs
            );
        }
        argmodes = ARR_DATA_PTR(arr);
    } else {
        argmodes = null_mut();
    }

    /* zero elements probably shouldn't happen, but handle it gracefully */
    if numargs <= 0 {
        *arg_names = null_mut();
        return 0;
    }

    /* extract input-argument names */
    inargnames =
        palloc((numargs as Size).wrapping_mul(size_of::<*mut c_char>())) as *mut *mut c_char;
    numinargs = 0;
    i = 0;
    while i < numargs {
        if argmodes.is_null()
            || *argmodes.offset(i as isize) == PROARGMODE_IN as c_char
            || *argmodes.offset(i as isize) == PROARGMODE_INOUT as c_char
            || *argmodes.offset(i as isize) == PROARGMODE_VARIADIC as c_char
        {
            let pname: *mut c_char = TextDatumGetCString(*argnames.offset(i as isize));

            if *pname != b'\0' as c_char {
                *inargnames.offset(numinargs as isize) = pname;
            } else {
                *inargnames.offset(numinargs as isize) = null_mut();
            }
            numinargs += 1;
        }
        i += 1;
    }

    *arg_names = inargnames;
    numinargs
}

/*
 * get_func_result_name
 *
 * If the function has exactly one output parameter, and that parameter
 * is named, return the name (as a palloc'd string).  Else return NULL.
 *
 * This is used to determine the default output column name for functions
 * returning scalar types.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_func_result_name(functionId: Oid) -> *mut c_char {
    pg_func!(get_func_result_name);
    let mut result: *mut c_char;
    let procTuple: HeapTuple;
    let proargmodes: Datum;
    let proargnames: Datum;
    let mut arr: *mut ArrayType;
    let numargs: c_int;
    let argmodes: *mut c_char;
    /* uninitialized in the C; deconstruct_array_builtin() sets it */
    let mut argnames: *mut Datum = null_mut();
    let mut numoutargs: c_int;
    /* uninitialized in the C; deconstruct_array_builtin() sets it */
    let mut nargnames: c_int = 0;
    let mut i: c_int;

    /* First fetch the function's pg_proc row */
    procTuple = SearchSysCache1(PROCOID, ObjectIdGetDatum(functionId));
    if !HeapTupleIsValid(procTuple) {
        elog!(ERROR, "cache lookup failed for function %u", functionId);
    }

    /* If there are no named OUT parameters, return NULL */
    if heap_attisnull(procTuple, Anum_pg_proc_proargmodes as c_int, null_mut())
        || heap_attisnull(procTuple, Anum_pg_proc_proargnames as c_int, null_mut())
    {
        result = null_mut();
    } else {
        /* Get the data out of the tuple */
        proargmodes =
            SysCacheGetAttrNotNull(PROCOID, procTuple, Anum_pg_proc_proargmodes as AttrNumber);
        proargnames =
            SysCacheGetAttrNotNull(PROCOID, procTuple, Anum_pg_proc_proargnames as AttrNumber);

        /*
         * We expect the arrays to be 1-D arrays of the right types; verify
         * that.  For the char array, we don't need to use deconstruct_array()
         * since the array data is just going to look like a C array of
         * values.
         */
        arr = DatumGetArrayTypeP(proargmodes); /* ensure not toasted */
        numargs = *ARR_DIMS(arr);
        if ARR_NDIM(arr) != 1
            || numargs < 0
            || ARR_HASNULL(arr)
            || ARR_ELEMTYPE(arr) != CHAROID as Oid
        {
            elog!(
                ERROR,
                "proargmodes is not a 1-D char array or it contains nulls"
            );
        }
        argmodes = ARR_DATA_PTR(arr);
        arr = DatumGetArrayTypeP(proargnames); /* ensure not toasted */
        if ARR_NDIM(arr) != 1
            || *ARR_DIMS(arr) != numargs
            || ARR_HASNULL(arr)
            || ARR_ELEMTYPE(arr) != TEXTOID as Oid
        {
            elog!(
                ERROR,
                "proargnames is not a 1-D text array of length %d or it contains nulls",
                numargs
            );
        }
        deconstruct_array_builtin(
            arr,
            TEXTOID as Oid,
            &raw mut argnames,
            null_mut(),
            &raw mut nargnames,
        );
        Assert!(nargnames == numargs);

        /* scan for output argument(s) */
        result = null_mut();
        numoutargs = 0;
        i = 0;
        while i < numargs {
            if *argmodes.offset(i as isize) == PROARGMODE_IN as c_char
                || *argmodes.offset(i as isize) == PROARGMODE_VARIADIC as c_char
            {
                i += 1;
                continue;
            }
            Assert!(
                *argmodes.offset(i as isize) == PROARGMODE_OUT as c_char
                    || *argmodes.offset(i as isize) == PROARGMODE_INOUT as c_char
                    || *argmodes.offset(i as isize) == PROARGMODE_TABLE as c_char
            );
            numoutargs += 1;
            if numoutargs > 1 {
                /* multiple out args, so forget it */
                result = null_mut();
                break;
            }
            result = TextDatumGetCString(*argnames.offset(i as isize));
            if result.is_null() || *result == b'\0' as c_char {
                /* Parameter is not named, so forget it */
                result = null_mut();
                break;
            }
            i += 1;
        }
    }

    ReleaseSysCache(procTuple);

    result
}

/*
 * build_function_result_tupdesc_t
 *
 * Given a pg_proc row for a function, return a tuple descriptor for the
 * result rowtype, or NULL if the function does not have OUT parameters.
 *
 * Note that this does not handle resolution of polymorphic types;
 * that is deliberate.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn build_function_result_tupdesc_t(procTuple: HeapTuple) -> TupleDesc {
    let procform: Form_pg_proc = GETSTRUCT(procTuple) as Form_pg_proc;
    let proallargtypes: Datum;
    let proargmodes: Datum;
    let mut proargnames: Datum;
    let mut isnull: bool = false;

    /* Return NULL if the function isn't declared to return RECORD */
    if (*procform).prorettype != RECORDOID as Oid {
        return null_mut();
    }

    /* If there are no OUT parameters, return NULL */
    if heap_attisnull(procTuple, Anum_pg_proc_proallargtypes as c_int, null_mut())
        || heap_attisnull(procTuple, Anum_pg_proc_proargmodes as c_int, null_mut())
    {
        return null_mut();
    }

    /* Get the data out of the tuple */
    proallargtypes = SysCacheGetAttrNotNull(
        PROCOID,
        procTuple,
        Anum_pg_proc_proallargtypes as AttrNumber,
    );
    proargmodes =
        SysCacheGetAttrNotNull(PROCOID, procTuple, Anum_pg_proc_proargmodes as AttrNumber);
    proargnames = SysCacheGetAttr(
        PROCOID,
        procTuple,
        Anum_pg_proc_proargnames as AttrNumber,
        &raw mut isnull,
    );
    if isnull {
        proargnames = PointerGetDatum(null_mut::<c_void>()); /* just to be sure */
    }

    build_function_result_tupdesc_d(
        (*procform).prokind,
        proallargtypes,
        proargmodes,
        proargnames,
    )
}

/*
 * build_function_result_tupdesc_d
 *
 * Build a RECORD function's tupledesc from the pg_proc proallargtypes,
 * proargmodes, and proargnames arrays.  This is split out for the
 * convenience of ProcedureCreate, which needs to be able to compute the
 * tupledesc before actually creating the function.
 *
 * For functions (but not for procedures), returns NULL if there are not at
 * least two OUT or INOUT arguments.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn build_function_result_tupdesc_d(
    prokind: c_char,
    proallargtypes: Datum,
    proargmodes: Datum,
    proargnames: Datum,
) -> TupleDesc {
    pg_func!(build_function_result_tupdesc_d);
    let desc: TupleDesc;
    let mut arr: *mut ArrayType;
    let numargs: c_int;
    let argtypes: *mut Oid;
    let argmodes: *mut c_char;
    let mut argnames: *mut Datum = null_mut();
    let outargtypes: *mut Oid;
    let outargnames: *mut *mut c_char;
    let mut numoutargs: c_int;
    /* uninitialized in the C; deconstruct_array_builtin() sets it */
    let mut nargnames: c_int = 0;
    let mut i: c_int;

    /* Can't have output args if columns are null */
    if proallargtypes == PointerGetDatum(null_mut::<c_void>())
        || proargmodes == PointerGetDatum(null_mut::<c_void>())
    {
        return null_mut();
    }

    /*
     * We expect the arrays to be 1-D arrays of the right types; verify that.
     * For the OID and char arrays, we don't need to use deconstruct_array()
     * since the array data is just going to look like a C array of values.
     */
    arr = DatumGetArrayTypeP(proallargtypes); /* ensure not toasted */
    numargs = *ARR_DIMS(arr);
    if ARR_NDIM(arr) != 1 || numargs < 0 || ARR_HASNULL(arr) || ARR_ELEMTYPE(arr) != OIDOID as Oid {
        elog!(
            ERROR,
            "proallargtypes is not a 1-D Oid array or it contains nulls"
        );
    }
    argtypes = ARR_DATA_PTR(arr) as *mut Oid;
    arr = DatumGetArrayTypeP(proargmodes); /* ensure not toasted */
    if ARR_NDIM(arr) != 1
        || *ARR_DIMS(arr) != numargs
        || ARR_HASNULL(arr)
        || ARR_ELEMTYPE(arr) != CHAROID as Oid
    {
        elog!(
            ERROR,
            "proargmodes is not a 1-D char array of length %d or it contains nulls",
            numargs
        );
    }
    argmodes = ARR_DATA_PTR(arr);
    if proargnames != PointerGetDatum(null_mut::<c_void>()) {
        arr = DatumGetArrayTypeP(proargnames); /* ensure not toasted */
        if ARR_NDIM(arr) != 1
            || *ARR_DIMS(arr) != numargs
            || ARR_HASNULL(arr)
            || ARR_ELEMTYPE(arr) != TEXTOID as Oid
        {
            elog!(
                ERROR,
                "proargnames is not a 1-D text array of length %d or it contains nulls",
                numargs
            );
        }
        deconstruct_array_builtin(
            arr,
            TEXTOID as Oid,
            &raw mut argnames,
            null_mut(),
            &raw mut nargnames,
        );
        Assert!(nargnames == numargs);
    }

    /* zero elements probably shouldn't happen, but handle it gracefully */
    if numargs <= 0 {
        return null_mut();
    }

    /* extract output-argument types and names */
    outargtypes = palloc((numargs as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
    outargnames =
        palloc((numargs as Size).wrapping_mul(size_of::<*mut c_char>())) as *mut *mut c_char;
    numoutargs = 0;
    i = 0;
    while i < numargs {
        let mut pname: *mut c_char;

        if *argmodes.offset(i as isize) == PROARGMODE_IN as c_char
            || *argmodes.offset(i as isize) == PROARGMODE_VARIADIC as c_char
        {
            i += 1;
            continue;
        }
        Assert!(
            *argmodes.offset(i as isize) == PROARGMODE_OUT as c_char
                || *argmodes.offset(i as isize) == PROARGMODE_INOUT as c_char
                || *argmodes.offset(i as isize) == PROARGMODE_TABLE as c_char
        );
        *outargtypes.offset(numoutargs as isize) = *argtypes.offset(i as isize);
        if !argnames.is_null() {
            pname = TextDatumGetCString(*argnames.offset(i as isize));
        } else {
            pname = null_mut();
        }
        if pname.is_null() || *pname == b'\0' as c_char {
            /* Parameter is not named, so gin up a column name */
            pname = psprintf!("column%d", numoutargs + 1);
        }
        *outargnames.offset(numoutargs as isize) = pname;
        numoutargs += 1;
        i += 1;
    }

    /*
     * If there is no output argument, or only one, the function does not
     * return tuples.
     */
    if numoutargs < 2 && prokind != PROKIND_PROCEDURE as c_char {
        return null_mut();
    }

    desc = CreateTemplateTupleDesc(numoutargs);
    i = 0;
    while i < numoutargs {
        TupleDescInitEntry(
            desc,
            (i + 1) as AttrNumber,
            *outargnames.offset(i as isize),
            *outargtypes.offset(i as isize),
            -1,
            0,
        );
        i += 1;
    }

    TupleDescFinalize(desc);

    desc
}

/*
 * RelationNameGetTupleDesc
 *
 * Given a (possibly qualified) relation name, build a TupleDesc.
 *
 * Note: while this works as advertised, it's seldom the best way to
 * build a tupdesc for a function's result type.  It's kept around
 * only for backwards compatibility with existing user-written code.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RelationNameGetTupleDesc(relname: *const c_char) -> TupleDesc {
    let relvar: *mut RangeVar;
    let rel: Relation;
    let tupdesc: TupleDesc;
    let relname_list: *mut List;

    /* Open relation and copy the tuple description */
    relname_list = stringToQualifiedNameList(relname, null_mut());
    relvar = makeRangeVarFromNameList(relname_list);
    rel = relation_openrv(relvar, AccessShareLock as LOCKMODE);
    tupdesc = CreateTupleDescCopy(RelationGetDescr(rel));
    relation_close(rel, AccessShareLock as LOCKMODE);

    tupdesc
}

/*
 * TypeGetTupleDesc
 *
 * Given a type Oid, build a TupleDesc.  (In most cases you should be
 * using get_call_result_type or one of its siblings instead of this
 * routine, so that you can handle OUT parameters, RECORD result type,
 * and polymorphic results.)
 *
 * If the type is composite, *and* a colaliases List is provided, *and*
 * the List is of natts length, use the aliases instead of the relation
 * attnames.  (NB: this usage is deprecated since it may result in
 * creation of unnecessary transient record types.)
 *
 * If the type is a base type, a single item alias List is required.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TypeGetTupleDesc(typeoid: Oid, colaliases: *mut List) -> TupleDesc {
    pg_func!(TypeGetTupleDesc);
    /* uninitialized in the C; get_type_func_class() sets it */
    let mut base_typeoid: Oid = 0;
    let functypclass: TypeFuncClass = get_type_func_class(typeoid, &raw mut base_typeoid);
    /* the C initializes it; every branch below assigns it or raises */
    #[allow(unused_assignments)]
    let mut tupdesc: TupleDesc = null_mut();

    /*
     * Build a suitable tupledesc representing the output rows.  We
     * intentionally do not support TYPEFUNC_COMPOSITE_DOMAIN here, as it's
     * unlikely that legacy callers of this obsolete function would be
     * prepared to apply domain constraints.
     */
    if functypclass == TYPEFUNC_COMPOSITE {
        /* Composite data type, e.g. a table's row type */
        tupdesc = lookup_rowtype_tupdesc_copy(base_typeoid, -1);

        if colaliases != NIL {
            let natts: c_int = (*tupdesc).natts;
            let mut varattno: c_int;

            /* does the list length match the number of attributes? */
            if list_length(colaliases) != natts {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!("number of aliases does not match number of columns")
                );
            }

            /* OK, use the aliases instead */
            varattno = 0;
            while varattno < natts {
                let label: *mut c_char = strVal(list_nth(colaliases, varattno));
                let attr: Form_pg_attribute = TupleDescAttr(tupdesc, varattno);

                if !label.is_null() {
                    namestrcpy(&raw mut (*attr).attname, label);
                }
                varattno += 1;
            }

            /* The tuple type is now an anonymous record type */
            (*tupdesc).tdtypeid = RECORDOID as Oid;
            (*tupdesc).tdtypmod = -1;
        }
    } else if functypclass == TYPEFUNC_SCALAR {
        /* Base data type, i.e. scalar */
        let attname: *mut c_char;

        /* the alias list is required for base types */
        if colaliases == NIL {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!("no column alias was provided")
            );
        }

        /* the alias list length must be 1 */
        if list_length(colaliases) != 1 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!("number of aliases does not match number of columns")
            );
        }

        /* OK, get the column alias */
        attname = strVal(*linitial(colaliases));

        tupdesc = CreateTemplateTupleDesc(1);
        TupleDescInitEntry(tupdesc, 1 as AttrNumber, attname, typeoid, -1, 0);
        TupleDescFinalize(tupdesc);
    } else if functypclass == TYPEFUNC_RECORD {
        /* XXX can't support this because typmod wasn't passed in ... */
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!("could not determine row description for function returning record")
        );
    } else {
        /* crummy error message, but parser should have caught this */
        elog!(ERROR, "function in FROM has unsupported return type");
    }

    tupdesc
}

/*
 * extract_variadic_args
 *
 * Extract a set of argument values, types and NULL markers for a given
 * input function which makes use of a VARIADIC input whose argument list
 * depends on the caller context. When doing a VARIADIC call, the caller
 * has provided one argument made of an array of values, so deconstruct the
 * array data before using it for the next processing. If no VARIADIC call
 * is used, just fill in the status data based on all the arguments given
 * by the caller.
 *
 * This function returns the number of arguments generated, or -1 in the
 * case of "VARIADIC NULL".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn extract_variadic_args(
    fcinfo: FunctionCallInfo,
    variadic_start: c_int,
    convert_unknown: bool,
    args: *mut *mut Datum,
    types: *mut *mut Oid,
    nulls: *mut *mut bool,
) -> c_int {
    pg_func!(extract_variadic_args);
    let variadic: bool = get_fn_expr_variadic((*fcinfo).flinfo);
    /* uninitialized in the C; set by deconstruct_array() or palloc0() */
    let mut args_res: *mut Datum = null_mut();
    /* uninitialized in the C; set by deconstruct_array() or palloc0() */
    let mut nulls_res: *mut bool = null_mut();
    let types_res: *mut Oid;
    /* uninitialized in the C; set by deconstruct_array() or the C's subtraction */
    let mut nargs: c_int = 0;
    let mut i: c_int;

    *args = null_mut();
    *types = null_mut();
    *nulls = null_mut();

    if variadic {
        let array_in: *mut ArrayType;
        let element_type: Oid;
        /* uninitialized in the C; get_typlenbyvalalign() sets them */
        let mut typbyval: bool = false;
        let mut typalign: c_char = 0;
        let mut typlen: int16 = 0;

        Assert!(PG_NARGS(fcinfo) as c_int == variadic_start.wrapping_add(1));

        if PG_ARGISNULL(fcinfo, variadic_start as usize) {
            return -1;
        }

        array_in = PG_GETARG_ARRAYTYPE_P(fcinfo, variadic_start as usize);
        element_type = ARR_ELEMTYPE(array_in);

        get_typlenbyvalalign(
            element_type,
            &raw mut typlen,
            &raw mut typbyval,
            &raw mut typalign,
        );
        deconstruct_array(
            array_in,
            element_type,
            typlen as c_int,
            typbyval,
            typalign,
            &raw mut args_res,
            &raw mut nulls_res,
            &raw mut nargs,
        );

        /* All the elements of the array have the same type */
        types_res = palloc0((nargs as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
        i = 0;
        while i < nargs {
            *types_res.offset(i as isize) = element_type;
            i += 1;
        }
    } else {
        nargs = (PG_NARGS(fcinfo) as c_int).wrapping_sub(variadic_start);
        Assert!(nargs > 0);
        nulls_res = palloc0((nargs as Size).wrapping_mul(size_of::<bool>())) as *mut bool;
        args_res = palloc0((nargs as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
        types_res = palloc0((nargs as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;

        i = 0;
        while i < nargs {
            *nulls_res.offset(i as isize) = PG_ARGISNULL(fcinfo, (i + variadic_start) as usize);
            *types_res.offset(i as isize) =
                get_fn_expr_argtype((*fcinfo).flinfo, i + variadic_start);

            /*
             * Turn a constant (more or less literal) value that's of unknown
             * type into text if required. Unknowns come in as a cstring
             * pointer. Note: for functions declared as taking type "any", the
             * parser will not do any type conversion on unknown-type literals
             * (that is, undecorated strings or NULLs).
             */
            if convert_unknown
                && *types_res.offset(i as isize) == UNKNOWNOID as Oid
                && get_fn_expr_arg_stable((*fcinfo).flinfo, i + variadic_start)
            {
                *types_res.offset(i as isize) = TEXTOID as Oid;

                if PG_ARGISNULL(fcinfo, (i + variadic_start) as usize) {
                    *args_res.offset(i as isize) = 0 as Datum;
                } else {
                    *args_res.offset(i as isize) = CStringGetTextDatum(PG_GETARG_POINTER(
                        fcinfo,
                        (i + variadic_start) as usize,
                    )
                        as *const c_char);
                }
            } else {
                /* no conversion needed, just take the datum as given */
                *args_res.offset(i as isize) =
                    PG_GETARG_DATUM(fcinfo, (i + variadic_start) as usize);
            }

            if !OidIsValid(*types_res.offset(i as isize))
                || (convert_unknown && *types_res.offset(i as isize) == UNKNOWNOID as Oid)
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("could not determine data type for argument %d", i + 1)
                );
            }
            i += 1;
        }
    }

    /* Fill in results */
    *args = args_res;
    *nulls = nulls_res;
    *types = types_res;

    nargs
}
