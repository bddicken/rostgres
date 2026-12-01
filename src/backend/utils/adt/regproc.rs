/*-------------------------------------------------------------------------
 *
 * regproc.rs
 *	  Functions for the built-in types regproc, regclass, regtype, etc.
 *
 * These types are all binary-compatible with type Oid, and rely on Oid
 * for comparison and so forth.  Their only interesting behavior is in
 * special I/O conversion routines.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/regproc.rs
 *
 * Ported from regproc.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcmp, strcmp, strlen, strspn};
use pg_sys::*;

pg_check_decl!(regprocin(_));
pg_check_decl!(to_regproc(_));
pg_check_decl!(regprocout(_));
pg_check_decl!(regprocrecv(_));
pg_check_decl!(regprocsend(_));
pg_check_decl!(regprocedurein(_));
pg_check_decl!(to_regprocedure(_));
pg_check_decl!(format_procedure(_));
pg_check_decl!(format_procedure_qualified(_));
pg_check_decl!(format_procedure_extended(_, _));
pg_check_decl!(format_procedure_parts(_, _, _, _));
pg_check_decl!(regprocedureout(_));
pg_check_decl!(regprocedurerecv(_));
pg_check_decl!(regproceduresend(_));
pg_check_decl!(regoperin(_));
pg_check_decl!(to_regoper(_));
pg_check_decl!(regoperout(_));
pg_check_decl!(regoperrecv(_));
pg_check_decl!(regopersend(_));
pg_check_decl!(regoperatorin(_));
pg_check_decl!(to_regoperator(_));
pg_check_decl!(format_operator_extended(_, _));
pg_check_decl!(format_operator(_));
pg_check_decl!(format_operator_qualified(_));
pg_check_decl!(format_operator_parts(_, _, _, _));
pg_check_decl!(regoperatorout(_));
pg_check_decl!(regoperatorrecv(_));
pg_check_decl!(regoperatorsend(_));
pg_check_decl!(regclassin(_));
pg_check_decl!(to_regclass(_));
pg_check_decl!(regclassout(_));
pg_check_decl!(regclassrecv(_));
pg_check_decl!(regclasssend(_));
pg_check_decl!(regcollationin(_));
pg_check_decl!(to_regcollation(_));
pg_check_decl!(regcollationout(_));
pg_check_decl!(regcollationrecv(_));
pg_check_decl!(regcollationsend(_));
pg_check_decl!(regtypein(_));
pg_check_decl!(to_regtype(_));
pg_check_decl!(to_regtypemod(_));
pg_check_decl!(regtypeout(_));
pg_check_decl!(regtyperecv(_));
pg_check_decl!(regtypesend(_));
pg_check_decl!(regconfigin(_));
pg_check_decl!(regconfigout(_));
pg_check_decl!(regconfigrecv(_));
pg_check_decl!(regconfigsend(_));
pg_check_decl!(regdictionaryin(_));
pg_check_decl!(regdictionaryout(_));
pg_check_decl!(regdictionaryrecv(_));
pg_check_decl!(regdictionarysend(_));
pg_check_decl!(regrolein(_));
pg_check_decl!(to_regrole(_));
pg_check_decl!(regroleout(_));
pg_check_decl!(regrolerecv(_));
pg_check_decl!(regrolesend(_));
pg_check_decl!(regnamespacein(_));
pg_check_decl!(to_regnamespace(_));
pg_check_decl!(regnamespaceout(_));
pg_check_decl!(regnamespacerecv(_));
pg_check_decl!(regnamespacesend(_));
pg_check_decl!(regdatabasein(_));
pg_check_decl!(to_regdatabase(_));
pg_check_decl!(regdatabaseout(_));
pg_check_decl!(regdatabaserecv(_));
pg_check_decl!(regdatabasesend(_));
pg_check_decl!(text_regclass(_));
pg_check_decl!(stringToQualifiedNameList(_, _));

/* procform->proargtypes.values[i], through the flexible array member */
unsafe fn proargtypes_value(procform: Form_pg_proc, i: c_int) -> Oid {
    *(&raw const (*procform).proargtypes.values)
        .cast::<Oid>()
        .offset(i as isize)
}

/* ErrorSaveContext escontext = {T_ErrorSaveContext}; the rest is zeroed */
fn new_escontext() -> ErrorSaveContext {
    ErrorSaveContext {
        type_: T_ErrorSaveContext,
        error_occurred: false,
        details_wanted: false,
        error_data: null_mut(),
    }
}

/*****************************************************************************
 *	 USER I/O ROUTINES														 *
 *****************************************************************************/

/*
 * regprocin		- converts "proname" to proc OID
 *
 * We also accept a numeric OID, for symmetry with the output routine.
 *
 * '-' signifies unknown (OID 0).  In all other cases, the input must
 * match an existing pg_proc entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regprocin(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(regprocin);
    let pro_name_or_oid: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let mut result: RegProcedure = 0;
    let names: *mut List;
    let clist: FuncCandidateList;
    /* uninitialized in the C; FuncnameGetCandidates() sets it */
    let mut fgc_flags: c_int = 0;

    /* Handle "-" or numeric OID */
    if parseDashOrOid(pro_name_or_oid, &raw mut result, escontext) {
        return ObjectIdGetDatum(result);
    }

    /* Else it's a name, possibly schema-qualified */

    /*
     * We should never get here in bootstrap mode, as all references should
     * have been resolved by genbki.pl.
     */
    if IsBootstrapProcessingMode() {
        elog!(ERROR, "regproc values must be OIDs in bootstrap mode");
    }

    /*
     * Normal case: parse the name into components and see if it matches any
     * pg_proc entries in the current search path.
     */
    names = stringToQualifiedNameList(pro_name_or_oid, escontext);
    if names == NIL {
        PG_RETURN_NULL!(fcinfo);
    }

    clist = FuncnameGetCandidates(
        names,
        -1,
        NIL,
        false,
        false,
        false,
        true,
        &raw mut fgc_flags,
    );

    if clist.is_null() {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!("function \"%s\" does not exist", pro_name_or_oid)
        );
    } else if !(*clist).next.is_null() {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_AMBIGUOUS_FUNCTION),
            errmsg!("more than one function named \"%s\"", pro_name_or_oid)
        );
    }

    result = (*clist).oid;

    ObjectIdGetDatum(result)
}

/*
 * to_regproc	- converts "proname" to proc OID
 *
 * If the name is not found, we return NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_regproc(fcinfo: FunctionCallInfo) -> Datum {
    let pro_name: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));
    /* uninitialized in the C; DirectInputFunctionCallSafe() sets it */
    let mut result: Datum = 0;
    let mut escontext: ErrorSaveContext = new_escontext();

    if !DirectInputFunctionCallSafe(
        Some(regprocin),
        pro_name,
        InvalidOid,
        -1,
        &raw mut escontext as *mut Node,
        &raw mut result,
    ) {
        PG_RETURN_NULL!(fcinfo);
    }
    result
}

/*
 * regprocout		- converts proc OID to "pro_name"
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regprocout(fcinfo: FunctionCallInfo) -> Datum {
    let proid: RegProcedure = PG_GETARG_OID(fcinfo, 0);
    let result: *mut c_char;
    let proctup: HeapTuple;

    if proid == InvalidOid {
        result = pstrdup(c"-".as_ptr());
        return CStringGetDatum(result);
    }

    proctup = SearchSysCache1(PROCOID as c_int, ObjectIdGetDatum(proid));

    if HeapTupleIsValid(proctup) {
        let procform: Form_pg_proc = GETSTRUCT(proctup) as Form_pg_proc;
        let proname: *mut c_char = NameStr(&raw const (*procform).proname);

        /*
         * In bootstrap mode, skip the fancy namespace stuff and just return
         * the proc name.  (This path is only needed for debugging output
         * anyway.)
         */
        if IsBootstrapProcessingMode() {
            result = pstrdup(proname);
        } else {
            let nspname: *mut c_char;
            let clist: FuncCandidateList;
            /* uninitialized in the C; FuncnameGetCandidates() sets it */
            let mut fgc_flags: c_int = 0;

            /*
             * Would this proc be found (uniquely!) by regprocin? If not,
             * qualify it.
             */
            clist = FuncnameGetCandidates(
                list_make1(makeString(proname)),
                -1,
                NIL,
                false,
                false,
                false,
                false,
                &raw mut fgc_flags,
            );
            if !clist.is_null() && (*clist).next.is_null() && (*clist).oid == proid {
                nspname = null_mut();
            } else {
                nspname = get_namespace_name((*procform).pronamespace);
            }

            result = quote_qualified_identifier(nspname, proname);
        }

        ReleaseSysCache(proctup);
    } else {
        /* If OID doesn't match any pg_proc entry, return it numerically */
        result = palloc(NAMEDATALEN as Size) as *mut c_char;
        snprintf!(result, NAMEDATALEN as usize, "%u", proid);
    }

    CStringGetDatum(result)
}

/*
 *		regprocrecv			- converts external binary format to regproc
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regprocrecv(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as oidrecv, so share code */
    oidrecv(fcinfo)
}

/*
 *		regprocsend			- converts regproc to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regprocsend(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as oidsend, so share code */
    oidsend(fcinfo)
}

/*
 * regprocedurein		- converts "proname(args)" to proc OID
 *
 * We also accept a numeric OID, for symmetry with the output routine.
 *
 * '-' signifies unknown (OID 0).  In all other cases, the input must
 * match an existing pg_proc entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regprocedurein(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(regprocedurein);
    let pro_name_or_oid: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let mut result: RegProcedure = 0;
    let mut names: *mut List = NIL;
    let mut nargs: c_int = 0;
    let mut argtypes: [Oid; FUNC_MAX_ARGS as usize] = [0; FUNC_MAX_ARGS as usize];
    let mut clist: FuncCandidateList;
    /* uninitialized in the C; FuncnameGetCandidates() sets it */
    let mut fgc_flags: c_int = 0;

    /* Handle "-" or numeric OID */
    if parseDashOrOid(pro_name_or_oid, &raw mut result, escontext) {
        return ObjectIdGetDatum(result);
    }

    /* The rest of this wouldn't work in bootstrap mode */
    if IsBootstrapProcessingMode() {
        elog!(ERROR, "regprocedure values must be OIDs in bootstrap mode");
    }

    /*
     * Else it's a name and arguments.  Parse the name and arguments, look up
     * potential matches in the current namespace search list, and scan to see
     * which one exactly matches the given argument types.  (There will not be
     * more than one match.)
     */
    if !parseNameAndArgTypes(
        pro_name_or_oid,
        false,
        &raw mut names,
        &raw mut nargs,
        argtypes.as_mut_ptr(),
        escontext,
    ) {
        PG_RETURN_NULL!(fcinfo);
    }

    clist = FuncnameGetCandidates(
        names,
        nargs,
        NIL,
        false,
        false,
        false,
        true,
        &raw mut fgc_flags,
    );

    while !clist.is_null() {
        if memcmp(
            (&raw const (*clist).args).cast::<c_void>(),
            argtypes.as_ptr().cast::<c_void>(),
            (nargs as usize).wrapping_mul(size_of::<Oid>()),
        ) == 0
        {
            break;
        }
        clist = (*clist).next;
    }

    if clist.is_null() {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!("function \"%s\" does not exist", pro_name_or_oid)
        );
    }

    result = (*clist).oid;

    ObjectIdGetDatum(result)
}

/*
 * to_regprocedure	- converts "proname(args)" to proc OID
 *
 * If the name is not found, we return NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_regprocedure(fcinfo: FunctionCallInfo) -> Datum {
    let pro_name: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));
    /* uninitialized in the C; DirectInputFunctionCallSafe() sets it */
    let mut result: Datum = 0;
    let mut escontext: ErrorSaveContext = new_escontext();

    if !DirectInputFunctionCallSafe(
        Some(regprocedurein),
        pro_name,
        InvalidOid,
        -1,
        &raw mut escontext as *mut Node,
        &raw mut result,
    ) {
        PG_RETURN_NULL!(fcinfo);
    }
    result
}

/*
 * format_procedure		- converts proc OID to "pro_name(args)"
 *
 * This exports the useful functionality of regprocedureout for use
 * in other backend modules.  The result is a palloc'd string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn format_procedure(procedure_oid: Oid) -> *mut c_char {
    format_procedure_extended(procedure_oid, 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn format_procedure_qualified(procedure_oid: Oid) -> *mut c_char {
    /* the int constant is converted to uint16 */
    format_procedure_extended(procedure_oid, FORMAT_PROC_FORCE_QUALIFY as uint16)
}

/*
 * format_procedure_extended - converts procedure OID to "pro_name(args)"
 *
 * This exports the useful functionality of regprocedureout for use
 * in other backend modules.  The result is a palloc'd string, or NULL.
 *
 * Routine to produce regprocedure names; see format_procedure above.
 *
 * The following bits in 'flags' modify the behavior:
 * - FORMAT_PROC_INVALID_AS_NULL
 *			if the procedure OID is invalid or unknown, return NULL instead
 *			of the numeric OID.
 * - FORMAT_PROC_FORCE_QUALIFY
 *			always schema-qualify procedure names, regardless of search_path
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn format_procedure_extended(
    procedure_oid: Oid,
    flags: uint16,
) -> *mut c_char {
    let result: *mut c_char;
    let proctup: HeapTuple;

    proctup = SearchSysCache1(PROCOID as c_int, ObjectIdGetDatum(procedure_oid));

    if HeapTupleIsValid(proctup) {
        let procform: Form_pg_proc = GETSTRUCT(proctup) as Form_pg_proc;
        let proname: *mut c_char = NameStr(&raw const (*procform).proname);
        let nargs: c_int = (*procform).pronargs as c_int;
        let mut i: c_int;
        let nspname: *mut c_char;
        let mut buf = MaybeUninit::<StringInfoData>::uninit();

        /* XXX no support here for bootstrap mode */
        Assert!(!IsBootstrapProcessingMode());

        initStringInfo(buf.as_mut_ptr());

        /*
         * Would this proc be found (given the right args) by regprocedurein?
         * If not, or if caller requests it, we need to qualify it.
         */
        if (flags as c_int & FORMAT_PROC_FORCE_QUALIFY) == 0 && FunctionIsVisible(procedure_oid) {
            nspname = null_mut();
        } else {
            nspname = get_namespace_name((*procform).pronamespace);
        }

        appendStringInfo!(
            buf.as_mut_ptr(),
            "%s(",
            quote_qualified_identifier(nspname, proname)
        );
        i = 0;
        while i < nargs {
            let thisargtype: Oid = proargtypes_value(procform, i);

            if i > 0 {
                appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);
            }
            appendStringInfoString(
                buf.as_mut_ptr(),
                if (flags as c_int & FORMAT_PROC_FORCE_QUALIFY) != 0 {
                    format_type_be_qualified(thisargtype)
                } else {
                    format_type_be(thisargtype)
                },
            );
            i += 1;
        }
        appendStringInfoChar(buf.as_mut_ptr(), b')' as c_char);

        result = (*buf.as_ptr()).data;

        ReleaseSysCache(proctup);
    } else if (flags as c_int & FORMAT_PROC_INVALID_AS_NULL) != 0 {
        /* If object is undefined, return NULL as wanted by caller */
        result = null_mut();
    } else {
        /* If OID doesn't match any pg_proc entry, return it numerically */
        result = palloc(NAMEDATALEN as Size) as *mut c_char;
        snprintf!(result, NAMEDATALEN as usize, "%u", procedure_oid);
    }

    result
}

/*
 * Output an objname/objargs representation for the procedure with the
 * given OID.  If it doesn't exist, an error is thrown.
 *
 * This can be used to feed get_object_address.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn format_procedure_parts(
    procedure_oid: Oid,
    objnames: *mut *mut List,
    objargs: *mut *mut List,
    missing_ok: bool,
) {
    pg_func!(format_procedure_parts);
    let proctup: HeapTuple;
    let procform: Form_pg_proc;
    let nargs: c_int;
    let mut i: c_int;

    proctup = SearchSysCache1(PROCOID as c_int, ObjectIdGetDatum(procedure_oid));

    if !HeapTupleIsValid(proctup) {
        if !missing_ok {
            elog!(
                ERROR,
                "cache lookup failed for procedure with OID %u",
                procedure_oid
            );
        }
        return;
    }

    procform = GETSTRUCT(proctup) as Form_pg_proc;
    nargs = (*procform).pronargs as c_int;

    *objnames = list_make2(
        get_namespace_name_or_temp((*procform).pronamespace),
        pstrdup(NameStr(&raw const (*procform).proname)),
    );
    *objargs = NIL;
    i = 0;
    while i < nargs {
        let thisargtype: Oid = proargtypes_value(procform, i);

        *objargs = lappend(
            *objargs,
            format_type_be_qualified(thisargtype) as *mut c_void,
        );
        i += 1;
    }

    ReleaseSysCache(proctup);
}

/*
 * regprocedureout		- converts proc OID to "pro_name(args)"
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regprocedureout(fcinfo: FunctionCallInfo) -> Datum {
    let proid: RegProcedure = PG_GETARG_OID(fcinfo, 0);
    let result: *mut c_char;

    if proid == InvalidOid {
        result = pstrdup(c"-".as_ptr());
    } else {
        result = format_procedure(proid);
    }

    CStringGetDatum(result)
}

/*
 *		regprocedurerecv			- converts external binary format to regprocedure
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regprocedurerecv(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as oidrecv, so share code */
    oidrecv(fcinfo)
}

/*
 *		regproceduresend			- converts regprocedure to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regproceduresend(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as oidsend, so share code */
    oidsend(fcinfo)
}

/*
 * regoperin		- converts "oprname" to operator OID
 *
 * We also accept a numeric OID, for symmetry with the output routine.
 *
 * '0' signifies unknown (OID 0).  In all other cases, the input must
 * match an existing pg_operator entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regoperin(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(regoperin);
    let opr_name_or_oid: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let mut result: Oid = 0;
    let names: *mut List;
    let clist: FuncCandidateList;
    /* uninitialized in the C; OpernameGetCandidates() sets it */
    let mut fgc_flags: c_int = 0;

    /* Handle "0" or numeric OID */
    if parseNumericOid(opr_name_or_oid, &raw mut result, escontext) {
        return ObjectIdGetDatum(result);
    }

    /* Else it's a name, possibly schema-qualified */

    /* The rest of this wouldn't work in bootstrap mode */
    if IsBootstrapProcessingMode() {
        elog!(ERROR, "regoper values must be OIDs in bootstrap mode");
    }

    /*
     * Normal case: parse the name into components and see if it matches any
     * pg_operator entries in the current search path.
     */
    names = stringToQualifiedNameList(opr_name_or_oid, escontext);
    if names == NIL {
        PG_RETURN_NULL!(fcinfo);
    }

    clist = OpernameGetCandidates(names, b'\0' as c_char, true, &raw mut fgc_flags);

    if clist.is_null() {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!("operator does not exist: %s", opr_name_or_oid)
        );
    } else if !(*clist).next.is_null() {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_AMBIGUOUS_FUNCTION),
            errmsg!("more than one operator named %s", opr_name_or_oid)
        );
    }

    result = (*clist).oid;

    ObjectIdGetDatum(result)
}

/*
 * to_regoper		- converts "oprname" to operator OID
 *
 * If the name is not found, we return NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_regoper(fcinfo: FunctionCallInfo) -> Datum {
    let opr_name: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));
    /* uninitialized in the C; DirectInputFunctionCallSafe() sets it */
    let mut result: Datum = 0;
    let mut escontext: ErrorSaveContext = new_escontext();

    if !DirectInputFunctionCallSafe(
        Some(regoperin),
        opr_name,
        InvalidOid,
        -1,
        &raw mut escontext as *mut Node,
        &raw mut result,
    ) {
        PG_RETURN_NULL!(fcinfo);
    }
    result
}

/*
 * regoperout		- converts operator OID to "opr_name"
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regoperout(fcinfo: FunctionCallInfo) -> Datum {
    let oprid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: *mut c_char;
    let opertup: HeapTuple;

    if oprid == InvalidOid {
        result = pstrdup(c"0".as_ptr());
        return CStringGetDatum(result);
    }

    opertup = SearchSysCache1(OPEROID as c_int, ObjectIdGetDatum(oprid));

    if HeapTupleIsValid(opertup) {
        let operform: Form_pg_operator = GETSTRUCT(opertup) as Form_pg_operator;
        let oprname: *mut c_char = NameStr(&raw const (*operform).oprname);

        /*
         * In bootstrap mode, skip the fancy namespace stuff and just return
         * the oper name.  (This path is only needed for debugging output
         * anyway.)
         */
        if IsBootstrapProcessingMode() {
            result = pstrdup(oprname);
        } else {
            let clist: FuncCandidateList;
            /* uninitialized in the C; OpernameGetCandidates() sets it */
            let mut fgc_flags: c_int = 0;

            /*
             * Would this oper be found (uniquely!) by regoperin? If not,
             * qualify it.
             */
            clist = OpernameGetCandidates(
                list_make1(makeString(oprname)),
                b'\0' as c_char,
                false,
                &raw mut fgc_flags,
            );
            if !clist.is_null() && (*clist).next.is_null() && (*clist).oid == oprid {
                result = pstrdup(oprname);
            } else {
                let mut nspname: *const c_char;

                nspname = get_namespace_name((*operform).oprnamespace);
                nspname = quote_identifier(nspname);
                result = palloc(
                    strlen(nspname)
                        .wrapping_add(strlen(oprname))
                        .wrapping_add(2),
                ) as *mut c_char;
                sprintf!(result, "%s.%s", nspname, oprname);
            }
        }

        ReleaseSysCache(opertup);
    } else {
        /*
         * If OID doesn't match any pg_operator entry, return it numerically
         */
        result = palloc(NAMEDATALEN as Size) as *mut c_char;
        snprintf!(result, NAMEDATALEN as usize, "%u", oprid);
    }

    CStringGetDatum(result)
}

/*
 *		regoperrecv			- converts external binary format to regoper
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regoperrecv(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as oidrecv, so share code */
    oidrecv(fcinfo)
}

/*
 *		regopersend			- converts regoper to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regopersend(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as oidsend, so share code */
    oidsend(fcinfo)
}

/*
 * regoperatorin		- converts "oprname(args)" to operator OID
 *
 * We also accept a numeric OID, for symmetry with the output routine.
 *
 * '0' signifies unknown (OID 0).  In all other cases, the input must
 * match an existing pg_operator entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regoperatorin(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(regoperatorin);
    let opr_name_or_oid: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let mut result: Oid = 0;
    let mut names: *mut List = NIL;
    let mut nargs: c_int = 0;
    let mut argtypes: [Oid; FUNC_MAX_ARGS as usize] = [0; FUNC_MAX_ARGS as usize];

    /* Handle "0" or numeric OID */
    if parseNumericOid(opr_name_or_oid, &raw mut result, escontext) {
        return ObjectIdGetDatum(result);
    }

    /* The rest of this wouldn't work in bootstrap mode */
    if IsBootstrapProcessingMode() {
        elog!(ERROR, "regoperator values must be OIDs in bootstrap mode");
    }

    /*
     * Else it's a name and arguments.  Parse the name and arguments, look up
     * potential matches in the current namespace search list, and scan to see
     * which one exactly matches the given argument types.  (There will not be
     * more than one match.)
     */
    if !parseNameAndArgTypes(
        opr_name_or_oid,
        true,
        &raw mut names,
        &raw mut nargs,
        argtypes.as_mut_ptr(),
        escontext,
    ) {
        PG_RETURN_NULL!(fcinfo);
    }

    if nargs == 1 {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_UNDEFINED_PARAMETER),
            errmsg!("missing argument"),
            errhint!("Use NONE to denote the missing argument of a unary operator.")
        );
    }
    if nargs != 2 {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_TOO_MANY_ARGUMENTS),
            errmsg!("too many arguments"),
            errhint!("Provide two argument types for operator.")
        );
    }

    result = OpernameGetOprid(names, argtypes[0], argtypes[1]);

    if !OidIsValid(result) {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!("operator does not exist: %s", opr_name_or_oid)
        );
    }

    ObjectIdGetDatum(result)
}

/*
 * to_regoperator	- converts "oprname(args)" to operator OID
 *
 * If the name is not found, we return NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_regoperator(fcinfo: FunctionCallInfo) -> Datum {
    let opr_name_or_oid: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));
    /* uninitialized in the C; DirectInputFunctionCallSafe() sets it */
    let mut result: Datum = 0;
    let mut escontext: ErrorSaveContext = new_escontext();

    if !DirectInputFunctionCallSafe(
        Some(regoperatorin),
        opr_name_or_oid,
        InvalidOid,
        -1,
        &raw mut escontext as *mut Node,
        &raw mut result,
    ) {
        PG_RETURN_NULL!(fcinfo);
    }
    result
}

/*
 * format_operator_extended - converts operator OID to "opr_name(args)"
 *
 * This exports the useful functionality of regoperatorout for use
 * in other backend modules.  The result is a palloc'd string, or NULL.
 *
 * The following bits in 'flags' modify the behavior:
 * - FORMAT_OPERATOR_INVALID_AS_NULL
 *			if the operator OID is invalid or unknown, return NULL instead
 *			of the numeric OID.
 * - FORMAT_OPERATOR_FORCE_QUALIFY
 *			always schema-qualify operator names, regardless of search_path
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn format_operator_extended(operator_oid: Oid, flags: uint16) -> *mut c_char {
    let result: *mut c_char;
    let opertup: HeapTuple;

    opertup = SearchSysCache1(OPEROID as c_int, ObjectIdGetDatum(operator_oid));

    if HeapTupleIsValid(opertup) {
        let operform: Form_pg_operator = GETSTRUCT(opertup) as Form_pg_operator;
        let oprname: *mut c_char = NameStr(&raw const (*operform).oprname);
        let nspname: *mut c_char;
        let mut buf = MaybeUninit::<StringInfoData>::uninit();

        /* XXX no support here for bootstrap mode */
        Assert!(!IsBootstrapProcessingMode());

        initStringInfo(buf.as_mut_ptr());

        /*
         * Would this oper be found (given the right args) by regoperatorin?
         * If not, or if caller explicitly requests it, we need to qualify it.
         */
        if (flags as c_int & FORMAT_OPERATOR_FORCE_QUALIFY) != 0 || !OperatorIsVisible(operator_oid)
        {
            nspname = get_namespace_name((*operform).oprnamespace);
            appendStringInfo!(buf.as_mut_ptr(), "%s.", quote_identifier(nspname));
        }

        appendStringInfo!(buf.as_mut_ptr(), "%s(", oprname);

        if (*operform).oprleft != 0 {
            appendStringInfo!(
                buf.as_mut_ptr(),
                "%s,",
                if (flags as c_int & FORMAT_OPERATOR_FORCE_QUALIFY) != 0 {
                    format_type_be_qualified((*operform).oprleft)
                } else {
                    format_type_be((*operform).oprleft)
                }
            );
        } else {
            appendStringInfoString(buf.as_mut_ptr(), c"NONE,".as_ptr());
        }

        if (*operform).oprright != 0 {
            appendStringInfo!(
                buf.as_mut_ptr(),
                "%s)",
                if (flags as c_int & FORMAT_OPERATOR_FORCE_QUALIFY) != 0 {
                    format_type_be_qualified((*operform).oprright)
                } else {
                    format_type_be((*operform).oprright)
                }
            );
        } else {
            appendStringInfoString(buf.as_mut_ptr(), c"NONE)".as_ptr());
        }

        result = (*buf.as_ptr()).data;

        ReleaseSysCache(opertup);
    } else if (flags as c_int & FORMAT_OPERATOR_INVALID_AS_NULL) != 0 {
        /* If object is undefined, return NULL as wanted by caller */
        result = null_mut();
    } else {
        /*
         * If OID doesn't match any pg_operator entry, return it numerically
         */
        result = palloc(NAMEDATALEN as Size) as *mut c_char;
        snprintf!(result, NAMEDATALEN as usize, "%u", operator_oid);
    }

    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn format_operator(operator_oid: Oid) -> *mut c_char {
    format_operator_extended(operator_oid, 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn format_operator_qualified(operator_oid: Oid) -> *mut c_char {
    /* the int constant is converted to uint16 */
    format_operator_extended(operator_oid, FORMAT_OPERATOR_FORCE_QUALIFY as uint16)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn format_operator_parts(
    operator_oid: Oid,
    objnames: *mut *mut List,
    objargs: *mut *mut List,
    missing_ok: bool,
) {
    pg_func!(format_operator_parts);
    let opertup: HeapTuple;
    let oprForm: Form_pg_operator;

    opertup = SearchSysCache1(OPEROID as c_int, ObjectIdGetDatum(operator_oid));
    if !HeapTupleIsValid(opertup) {
        if !missing_ok {
            elog!(
                ERROR,
                "cache lookup failed for operator with OID %u",
                operator_oid
            );
        }
        return;
    }

    oprForm = GETSTRUCT(opertup) as Form_pg_operator;
    *objnames = list_make2(
        get_namespace_name_or_temp((*oprForm).oprnamespace),
        pstrdup(NameStr(&raw const (*oprForm).oprname)),
    );
    *objargs = NIL;
    if (*oprForm).oprleft != 0 {
        *objargs = lappend(
            *objargs,
            format_type_be_qualified((*oprForm).oprleft) as *mut c_void,
        );
    }
    if (*oprForm).oprright != 0 {
        *objargs = lappend(
            *objargs,
            format_type_be_qualified((*oprForm).oprright) as *mut c_void,
        );
    }

    ReleaseSysCache(opertup);
}

/*
 * regoperatorout		- converts operator OID to "opr_name(args)"
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regoperatorout(fcinfo: FunctionCallInfo) -> Datum {
    let oprid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: *mut c_char;

    if oprid == InvalidOid {
        result = pstrdup(c"0".as_ptr());
    } else {
        result = format_operator(oprid);
    }

    CStringGetDatum(result)
}

/*
 *		regoperatorrecv			- converts external binary format to regoperator
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regoperatorrecv(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as oidrecv, so share code */
    oidrecv(fcinfo)
}

/*
 *		regoperatorsend			- converts regoperator to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regoperatorsend(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as oidsend, so share code */
    oidsend(fcinfo)
}

/*
 * regclassin		- converts "classname" to class OID
 *
 * We also accept a numeric OID, for symmetry with the output routine.
 *
 * '-' signifies unknown (OID 0).  In all other cases, the input must
 * match an existing pg_class entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regclassin(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(regclassin);
    let class_name_or_oid: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let mut result: Oid = 0;
    let names: *mut List;

    /* Handle "-" or numeric OID */
    if parseDashOrOid(class_name_or_oid, &raw mut result, escontext) {
        return ObjectIdGetDatum(result);
    }

    /* Else it's a name, possibly schema-qualified */

    /* The rest of this wouldn't work in bootstrap mode */
    if IsBootstrapProcessingMode() {
        elog!(ERROR, "regclass values must be OIDs in bootstrap mode");
    }

    /*
     * Normal case: parse the name into components and see if it matches any
     * pg_class entries in the current search path.
     */
    names = stringToQualifiedNameList(class_name_or_oid, escontext);
    if names == NIL {
        PG_RETURN_NULL!(fcinfo);
    }

    /* We might not even have permissions on this relation; don't lock it. */
    result = RangeVarGetRelid(makeRangeVarFromNameList(names), NoLock as LOCKMODE, true);

    if !OidIsValid(result) {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_UNDEFINED_TABLE),
            errmsg!("relation \"%s\" does not exist", NameListToString(names))
        );
    }

    ObjectIdGetDatum(result)
}

/*
 * to_regclass		- converts "classname" to class OID
 *
 * If the name is not found, we return NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_regclass(fcinfo: FunctionCallInfo) -> Datum {
    let class_name: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));
    /* uninitialized in the C; DirectInputFunctionCallSafe() sets it */
    let mut result: Datum = 0;
    let mut escontext: ErrorSaveContext = new_escontext();

    if !DirectInputFunctionCallSafe(
        Some(regclassin),
        class_name,
        InvalidOid,
        -1,
        &raw mut escontext as *mut Node,
        &raw mut result,
    ) {
        PG_RETURN_NULL!(fcinfo);
    }
    result
}

/*
 * regclassout		- converts class OID to "class_name"
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regclassout(fcinfo: FunctionCallInfo) -> Datum {
    let classid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: *mut c_char;
    let classtup: HeapTuple;

    if classid == InvalidOid {
        result = pstrdup(c"-".as_ptr());
        return CStringGetDatum(result);
    }

    classtup = SearchSysCache1(RELOID as c_int, ObjectIdGetDatum(classid));

    if HeapTupleIsValid(classtup) {
        let classform: Form_pg_class = GETSTRUCT(classtup) as Form_pg_class;
        let classname: *mut c_char = NameStr(&raw const (*classform).relname);

        /*
         * In bootstrap mode, skip the fancy namespace stuff and just return
         * the class name.  (This path is only needed for debugging output
         * anyway.)
         */
        if IsBootstrapProcessingMode() {
            result = pstrdup(classname);
        } else {
            let nspname: *mut c_char;

            /*
             * Would this class be found by regclassin? If not, qualify it.
             */
            if RelationIsVisible(classid) {
                nspname = null_mut();
            } else {
                nspname = get_namespace_name((*classform).relnamespace);
            }

            result = quote_qualified_identifier(nspname, classname);
        }

        ReleaseSysCache(classtup);
    } else {
        /* If OID doesn't match any pg_class entry, return it numerically */
        result = palloc(NAMEDATALEN as Size) as *mut c_char;
        snprintf!(result, NAMEDATALEN as usize, "%u", classid);
    }

    CStringGetDatum(result)
}

/*
 *		regclassrecv			- converts external binary format to regclass
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regclassrecv(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as oidrecv, so share code */
    oidrecv(fcinfo)
}

/*
 *		regclasssend			- converts regclass to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regclasssend(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as oidsend, so share code */
    oidsend(fcinfo)
}

/*
 * regcollationin		- converts "collationname" to collation OID
 *
 * We also accept a numeric OID, for symmetry with the output routine.
 *
 * '-' signifies unknown (OID 0).  In all other cases, the input must
 * match an existing pg_collation entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regcollationin(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(regcollationin);
    let collation_name_or_oid: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let mut result: Oid = 0;
    let names: *mut List;

    /* Handle "-" or numeric OID */
    if parseDashOrOid(collation_name_or_oid, &raw mut result, escontext) {
        return ObjectIdGetDatum(result);
    }

    /* Else it's a name, possibly schema-qualified */

    /* The rest of this wouldn't work in bootstrap mode */
    if IsBootstrapProcessingMode() {
        elog!(ERROR, "regcollation values must be OIDs in bootstrap mode");
    }

    /*
     * Normal case: parse the name into components and see if it matches any
     * pg_collation entries in the current search path.
     */
    names = stringToQualifiedNameList(collation_name_or_oid, escontext);
    if names == NIL {
        PG_RETURN_NULL!(fcinfo);
    }

    result = get_collation_oid(names, true);

    if !OidIsValid(result) {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "collation \"%s\" for encoding \"%s\" does not exist",
                NameListToString(names),
                GetDatabaseEncodingName()
            )
        );
    }

    ObjectIdGetDatum(result)
}

/*
 * to_regcollation		- converts "collationname" to collation OID
 *
 * If the name is not found, we return NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_regcollation(fcinfo: FunctionCallInfo) -> Datum {
    let collation_name: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));
    /* uninitialized in the C; DirectInputFunctionCallSafe() sets it */
    let mut result: Datum = 0;
    let mut escontext: ErrorSaveContext = new_escontext();

    if !DirectInputFunctionCallSafe(
        Some(regcollationin),
        collation_name,
        InvalidOid,
        -1,
        &raw mut escontext as *mut Node,
        &raw mut result,
    ) {
        PG_RETURN_NULL!(fcinfo);
    }
    result
}

/*
 * regcollationout		- converts collation OID to "collation_name"
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regcollationout(fcinfo: FunctionCallInfo) -> Datum {
    let collationid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: *mut c_char;
    let collationtup: HeapTuple;

    if collationid == InvalidOid {
        result = pstrdup(c"-".as_ptr());
        return CStringGetDatum(result);
    }

    collationtup = SearchSysCache1(COLLOID as c_int, ObjectIdGetDatum(collationid));

    if HeapTupleIsValid(collationtup) {
        let collationform: Form_pg_collation = GETSTRUCT(collationtup) as Form_pg_collation;
        let collationname: *mut c_char = NameStr(&raw const (*collationform).collname);

        /*
         * In bootstrap mode, skip the fancy namespace stuff and just return
         * the collation name.  (This path is only needed for debugging output
         * anyway.)
         */
        if IsBootstrapProcessingMode() {
            result = pstrdup(collationname);
        } else {
            let nspname: *mut c_char;

            /*
             * Would this collation be found by regcollationin? If not,
             * qualify it.
             */
            if CollationIsVisible(collationid) {
                nspname = null_mut();
            } else {
                nspname = get_namespace_name((*collationform).collnamespace);
            }

            result = quote_qualified_identifier(nspname, collationname);
        }

        ReleaseSysCache(collationtup);
    } else {
        /* If OID doesn't match any pg_collation entry, return it numerically */
        result = palloc(NAMEDATALEN as Size) as *mut c_char;
        snprintf!(result, NAMEDATALEN as usize, "%u", collationid);
    }

    CStringGetDatum(result)
}

/*
 *		regcollationrecv			- converts external binary format to regcollation
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regcollationrecv(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as oidrecv, so share code */
    oidrecv(fcinfo)
}

/*
 *		regcollationsend			- converts regcollation to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regcollationsend(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as oidsend, so share code */
    oidsend(fcinfo)
}

/*
 * regtypein		- converts "typename" to type OID
 *
 * The type name can be specified using the full type syntax recognized by
 * the parser; for example, DOUBLE PRECISION and INTEGER[] will work and be
 * translated to the correct type names.  (We ignore any typmod info
 * generated by the parser, however.)
 *
 * We also accept a numeric OID, for symmetry with the output routine,
 * and for possible use in bootstrap mode.
 *
 * '-' signifies unknown (OID 0).  In all other cases, the input must
 * match an existing pg_type entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regtypein(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(regtypein);
    let typ_name_or_oid: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let mut result: Oid = 0;
    /* uninitialized in the C; parseTypeString() may set it */
    let mut typmod: int32 = 0;

    /* Handle "-" or numeric OID */
    if parseDashOrOid(typ_name_or_oid, &raw mut result, escontext) {
        return ObjectIdGetDatum(result);
    }

    /* Else it's a type name, possibly schema-qualified or decorated */

    /* The rest of this wouldn't work in bootstrap mode */
    if IsBootstrapProcessingMode() {
        elog!(ERROR, "regtype values must be OIDs in bootstrap mode");
    }

    /*
     * Normal case: invoke the full parser to deal with special cases such as
     * array syntax.  We don't need to check for parseTypeString failure,
     * since we'll just return anyway.
     */
    let _ = parseTypeString(typ_name_or_oid, &raw mut result, &raw mut typmod, escontext);

    ObjectIdGetDatum(result)
}

/*
 * to_regtype		- converts "typename" to type OID
 *
 * If the name is not found, we return NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_regtype(fcinfo: FunctionCallInfo) -> Datum {
    let typ_name: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));
    /* uninitialized in the C; DirectInputFunctionCallSafe() sets it */
    let mut result: Datum = 0;
    let mut escontext: ErrorSaveContext = new_escontext();

    if !DirectInputFunctionCallSafe(
        Some(regtypein),
        typ_name,
        InvalidOid,
        -1,
        &raw mut escontext as *mut Node,
        &raw mut result,
    ) {
        PG_RETURN_NULL!(fcinfo);
    }
    result
}

/*
 * to_regtypemod	- converts "typename" to type modifier
 *
 * If the name is not found, we return NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_regtypemod(fcinfo: FunctionCallInfo) -> Datum {
    let typ_name: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));
    /* uninitialized in the C; parseTypeString() sets them on success */
    let mut typid: Oid = 0;
    let mut typmod: int32 = 0;
    let mut escontext: ErrorSaveContext = new_escontext();

    /* We rely on parseTypeString to parse the input. */
    if !parseTypeString(
        typ_name,
        &raw mut typid,
        &raw mut typmod,
        &raw mut escontext as *mut Node,
    ) {
        PG_RETURN_NULL!(fcinfo);
    }

    Int32GetDatum(typmod)
}

/*
 * regtypeout		- converts type OID to "typ_name"
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regtypeout(fcinfo: FunctionCallInfo) -> Datum {
    let typid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: *mut c_char;
    let typetup: HeapTuple;

    if typid == InvalidOid {
        result = pstrdup(c"-".as_ptr());
        return CStringGetDatum(result);
    }

    typetup = SearchSysCache1(TYPEOID as c_int, ObjectIdGetDatum(typid));

    if HeapTupleIsValid(typetup) {
        let typeform: Form_pg_type = GETSTRUCT(typetup) as Form_pg_type;

        /*
         * In bootstrap mode, skip the fancy namespace stuff and just return
         * the type name.  (This path is only needed for debugging output
         * anyway.)
         */
        if IsBootstrapProcessingMode() {
            let typname: *mut c_char = NameStr(&raw const (*typeform).typname);

            result = pstrdup(typname);
        } else {
            result = format_type_be(typid);
        }

        ReleaseSysCache(typetup);
    } else {
        /* If OID doesn't match any pg_type entry, return it numerically */
        result = palloc(NAMEDATALEN as Size) as *mut c_char;
        snprintf!(result, NAMEDATALEN as usize, "%u", typid);
    }

    CStringGetDatum(result)
}

/*
 *		regtyperecv			- converts external binary format to regtype
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regtyperecv(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as oidrecv, so share code */
    oidrecv(fcinfo)
}

/*
 *		regtypesend			- converts regtype to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regtypesend(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as oidsend, so share code */
    oidsend(fcinfo)
}

/*
 * regconfigin		- converts "tsconfigname" to tsconfig OID
 *
 * We also accept a numeric OID, for symmetry with the output routine.
 *
 * '-' signifies unknown (OID 0).  In all other cases, the input must
 * match an existing pg_ts_config entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regconfigin(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(regconfigin);
    let cfg_name_or_oid: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let mut result: Oid = 0;
    let names: *mut List;

    /* Handle "-" or numeric OID */
    if parseDashOrOid(cfg_name_or_oid, &raw mut result, escontext) {
        return ObjectIdGetDatum(result);
    }

    /* The rest of this wouldn't work in bootstrap mode */
    if IsBootstrapProcessingMode() {
        elog!(ERROR, "regconfig values must be OIDs in bootstrap mode");
    }

    /*
     * Normal case: parse the name into components and see if it matches any
     * pg_ts_config entries in the current search path.
     */
    names = stringToQualifiedNameList(cfg_name_or_oid, escontext);
    if names == NIL {
        PG_RETURN_NULL!(fcinfo);
    }

    result = get_ts_config_oid(names, true);

    if !OidIsValid(result) {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "text search configuration \"%s\" does not exist",
                NameListToString(names)
            )
        );
    }

    ObjectIdGetDatum(result)
}

/*
 * regconfigout		- converts tsconfig OID to "tsconfigname"
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regconfigout(fcinfo: FunctionCallInfo) -> Datum {
    let cfgid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: *mut c_char;
    let cfgtup: HeapTuple;

    if cfgid == InvalidOid {
        result = pstrdup(c"-".as_ptr());
        return CStringGetDatum(result);
    }

    cfgtup = SearchSysCache1(TSCONFIGOID as c_int, ObjectIdGetDatum(cfgid));

    if HeapTupleIsValid(cfgtup) {
        let cfgform: Form_pg_ts_config = GETSTRUCT(cfgtup) as Form_pg_ts_config;
        let cfgname: *mut c_char = NameStr(&raw const (*cfgform).cfgname);
        let nspname: *mut c_char;

        /*
         * Would this config be found by regconfigin? If not, qualify it.
         */
        if TSConfigIsVisible(cfgid) {
            nspname = null_mut();
        } else {
            nspname = get_namespace_name((*cfgform).cfgnamespace);
        }

        result = quote_qualified_identifier(nspname, cfgname);

        ReleaseSysCache(cfgtup);
    } else {
        /* If OID doesn't match any pg_ts_config row, return it numerically */
        result = palloc(NAMEDATALEN as Size) as *mut c_char;
        snprintf!(result, NAMEDATALEN as usize, "%u", cfgid);
    }

    CStringGetDatum(result)
}

/*
 *		regconfigrecv			- converts external binary format to regconfig
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regconfigrecv(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as oidrecv, so share code */
    oidrecv(fcinfo)
}

/*
 *		regconfigsend			- converts regconfig to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regconfigsend(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as oidsend, so share code */
    oidsend(fcinfo)
}

/*
 * regdictionaryin		- converts "tsdictionaryname" to tsdictionary OID
 *
 * We also accept a numeric OID, for symmetry with the output routine.
 *
 * '-' signifies unknown (OID 0).  In all other cases, the input must
 * match an existing pg_ts_dict entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regdictionaryin(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(regdictionaryin);
    let dict_name_or_oid: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let mut result: Oid = 0;
    let names: *mut List;

    /* Handle "-" or numeric OID */
    if parseDashOrOid(dict_name_or_oid, &raw mut result, escontext) {
        return ObjectIdGetDatum(result);
    }

    /* The rest of this wouldn't work in bootstrap mode */
    if IsBootstrapProcessingMode() {
        elog!(ERROR, "regdictionary values must be OIDs in bootstrap mode");
    }

    /*
     * Normal case: parse the name into components and see if it matches any
     * pg_ts_dict entries in the current search path.
     */
    names = stringToQualifiedNameList(dict_name_or_oid, escontext);
    if names == NIL {
        PG_RETURN_NULL!(fcinfo);
    }

    result = get_ts_dict_oid(names, true);

    if !OidIsValid(result) {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "text search dictionary \"%s\" does not exist",
                NameListToString(names)
            )
        );
    }

    ObjectIdGetDatum(result)
}

/*
 * regdictionaryout		- converts tsdictionary OID to "tsdictionaryname"
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regdictionaryout(fcinfo: FunctionCallInfo) -> Datum {
    let dictid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: *mut c_char;
    let dicttup: HeapTuple;

    if dictid == InvalidOid {
        result = pstrdup(c"-".as_ptr());
        return CStringGetDatum(result);
    }

    dicttup = SearchSysCache1(TSDICTOID as c_int, ObjectIdGetDatum(dictid));

    if HeapTupleIsValid(dicttup) {
        let dictform: Form_pg_ts_dict = GETSTRUCT(dicttup) as Form_pg_ts_dict;
        let dictname: *mut c_char = NameStr(&raw const (*dictform).dictname);
        let nspname: *mut c_char;

        /*
         * Would this dictionary be found by regdictionaryin? If not, qualify
         * it.
         */
        if TSDictionaryIsVisible(dictid) {
            nspname = null_mut();
        } else {
            nspname = get_namespace_name((*dictform).dictnamespace);
        }

        result = quote_qualified_identifier(nspname, dictname);

        ReleaseSysCache(dicttup);
    } else {
        /* If OID doesn't match any pg_ts_dict row, return it numerically */
        result = palloc(NAMEDATALEN as Size) as *mut c_char;
        snprintf!(result, NAMEDATALEN as usize, "%u", dictid);
    }

    CStringGetDatum(result)
}

/*
 *		regdictionaryrecv	- converts external binary format to regdictionary
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regdictionaryrecv(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as oidrecv, so share code */
    oidrecv(fcinfo)
}

/*
 *		regdictionarysend	- converts regdictionary to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regdictionarysend(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as oidsend, so share code */
    oidsend(fcinfo)
}

/*
 * regrolein	- converts "rolename" to role OID
 *
 * We also accept a numeric OID, for symmetry with the output routine.
 *
 * '-' signifies unknown (OID 0).  In all other cases, the input must
 * match an existing pg_authid entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regrolein(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(regrolein);
    let role_name_or_oid: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let mut result: Oid = 0;
    let names: *mut List;

    /* Handle "-" or numeric OID */
    if parseDashOrOid(role_name_or_oid, &raw mut result, escontext) {
        return ObjectIdGetDatum(result);
    }

    /* The rest of this wouldn't work in bootstrap mode */
    if IsBootstrapProcessingMode() {
        elog!(ERROR, "regrole values must be OIDs in bootstrap mode");
    }

    /* Normal case: see if the name matches any pg_authid entry. */
    names = stringToQualifiedNameList(role_name_or_oid, escontext);
    if names == NIL {
        PG_RETURN_NULL!(fcinfo);
    }

    if list_length(names) != 1 {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_INVALID_NAME),
            errmsg!("invalid name syntax")
        );
    }

    result = get_role_oid(strVal(*linitial(names)), true);

    if !OidIsValid(result) {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("role \"%s\" does not exist", strVal(*linitial(names)))
        );
    }

    ObjectIdGetDatum(result)
}

/*
 * to_regrole		- converts "rolename" to role OID
 *
 * If the name is not found, we return NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_regrole(fcinfo: FunctionCallInfo) -> Datum {
    let role_name: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));
    /* uninitialized in the C; DirectInputFunctionCallSafe() sets it */
    let mut result: Datum = 0;
    let mut escontext: ErrorSaveContext = new_escontext();

    if !DirectInputFunctionCallSafe(
        Some(regrolein),
        role_name,
        InvalidOid,
        -1,
        &raw mut escontext as *mut Node,
        &raw mut result,
    ) {
        PG_RETURN_NULL!(fcinfo);
    }
    result
}

/*
 * regroleout		- converts role OID to "role_name"
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regroleout(fcinfo: FunctionCallInfo) -> Datum {
    let roleoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let mut result: *mut c_char;

    if roleoid == InvalidOid {
        result = pstrdup(c"-".as_ptr());
        return CStringGetDatum(result);
    }

    result = GetUserNameFromId(roleoid, true);

    if !result.is_null() {
        /* pstrdup is not really necessary, but it avoids a compiler warning */
        result = pstrdup(quote_identifier(result));
    } else {
        /* If OID doesn't match any role, return it numerically */
        result = palloc(NAMEDATALEN as Size) as *mut c_char;
        snprintf!(result, NAMEDATALEN as usize, "%u", roleoid);
    }

    CStringGetDatum(result)
}

/*
 *		regrolerecv - converts external binary format to regrole
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regrolerecv(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as oidrecv, so share code */
    oidrecv(fcinfo)
}

/*
 *		regrolesend - converts regrole to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regrolesend(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as oidsend, so share code */
    oidsend(fcinfo)
}

/*
 * regnamespacein		- converts "nspname" to namespace OID
 *
 * We also accept a numeric OID, for symmetry with the output routine.
 *
 * '-' signifies unknown (OID 0).  In all other cases, the input must
 * match an existing pg_namespace entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regnamespacein(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(regnamespacein);
    let nsp_name_or_oid: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let mut result: Oid = 0;
    let names: *mut List;

    /* Handle "-" or numeric OID */
    if parseDashOrOid(nsp_name_or_oid, &raw mut result, escontext) {
        return ObjectIdGetDatum(result);
    }

    /* The rest of this wouldn't work in bootstrap mode */
    if IsBootstrapProcessingMode() {
        elog!(ERROR, "regnamespace values must be OIDs in bootstrap mode");
    }

    /* Normal case: see if the name matches any pg_namespace entry. */
    names = stringToQualifiedNameList(nsp_name_or_oid, escontext);
    if names == NIL {
        PG_RETURN_NULL!(fcinfo);
    }

    if list_length(names) != 1 {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_INVALID_NAME),
            errmsg!("invalid name syntax")
        );
    }

    result = get_namespace_oid(strVal(*linitial(names)), true);

    if !OidIsValid(result) {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_UNDEFINED_SCHEMA),
            errmsg!("schema \"%s\" does not exist", strVal(*linitial(names)))
        );
    }

    ObjectIdGetDatum(result)
}

/*
 * to_regnamespace		- converts "nspname" to namespace OID
 *
 * If the name is not found, we return NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_regnamespace(fcinfo: FunctionCallInfo) -> Datum {
    let nsp_name: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));
    /* uninitialized in the C; DirectInputFunctionCallSafe() sets it */
    let mut result: Datum = 0;
    let mut escontext: ErrorSaveContext = new_escontext();

    if !DirectInputFunctionCallSafe(
        Some(regnamespacein),
        nsp_name,
        InvalidOid,
        -1,
        &raw mut escontext as *mut Node,
        &raw mut result,
    ) {
        PG_RETURN_NULL!(fcinfo);
    }
    result
}

/*
 * regnamespaceout		- converts namespace OID to "nsp_name"
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regnamespaceout(fcinfo: FunctionCallInfo) -> Datum {
    let nspid: Oid = PG_GETARG_OID(fcinfo, 0);
    let mut result: *mut c_char;

    if nspid == InvalidOid {
        result = pstrdup(c"-".as_ptr());
        return CStringGetDatum(result);
    }

    result = get_namespace_name(nspid);

    if !result.is_null() {
        /* pstrdup is not really necessary, but it avoids a compiler warning */
        result = pstrdup(quote_identifier(result));
    } else {
        /* If OID doesn't match any namespace, return it numerically */
        result = palloc(NAMEDATALEN as Size) as *mut c_char;
        snprintf!(result, NAMEDATALEN as usize, "%u", nspid);
    }

    CStringGetDatum(result)
}

/*
 *		regnamespacerecv	- converts external binary format to regnamespace
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regnamespacerecv(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as oidrecv, so share code */
    oidrecv(fcinfo)
}

/*
 *		regnamespacesend		- converts regnamespace to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regnamespacesend(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as oidsend, so share code */
    oidsend(fcinfo)
}

/*
 * regdatabasein - converts database name to database OID
 *
 * We also accept a numeric OID, for symmetry with the output routine.
 *
 * '-' signifies unknown (OID 0).  In all other cases, the input must
 * match an existing pg_database entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regdatabasein(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(regdatabasein);
    let db_name_or_oid: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let mut result: Oid = 0;
    let names: *mut List;

    /* Handle "-" or numeric OID */
    if parseDashOrOid(db_name_or_oid, &raw mut result, escontext) {
        return ObjectIdGetDatum(result);
    }

    /* The rest of this wouldn't work in bootstrap mode */
    if IsBootstrapProcessingMode() {
        elog!(ERROR, "regdatabase values must be OIDs in bootstrap mode");
    }

    /* Normal case: see if the name matches any pg_database entry. */
    names = stringToQualifiedNameList(db_name_or_oid, escontext);
    if names == NIL {
        PG_RETURN_NULL!(fcinfo);
    }

    if list_length(names) != 1 {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_INVALID_NAME),
            errmsg!("invalid name syntax")
        );
    }

    result = get_database_oid(strVal(*linitial(names)), true);

    if !OidIsValid(result) {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("database \"%s\" does not exist", strVal(*linitial(names)))
        );
    }

    ObjectIdGetDatum(result)
}

/*
 * to_regdatabase - converts database name to database OID
 *
 * If the name is not found, we return NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_regdatabase(fcinfo: FunctionCallInfo) -> Datum {
    let db_name: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));
    /* uninitialized in the C; DirectInputFunctionCallSafe() sets it */
    let mut result: Datum = 0;
    let mut escontext: ErrorSaveContext = new_escontext();

    if !DirectInputFunctionCallSafe(
        Some(regdatabasein),
        db_name,
        InvalidOid,
        -1,
        &raw mut escontext as *mut Node,
        &raw mut result,
    ) {
        PG_RETURN_NULL!(fcinfo);
    }
    result
}

/*
 * regdatabaseout - converts database OID to database name
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regdatabaseout(fcinfo: FunctionCallInfo) -> Datum {
    let dboid: Oid = PG_GETARG_OID(fcinfo, 0);
    let mut result: *mut c_char;

    if dboid == InvalidOid {
        result = pstrdup(c"-".as_ptr());
        return CStringGetDatum(result);
    }

    result = get_database_name(dboid);

    if !result.is_null() {
        /* pstrdup is not really necessary, but it avoids a compiler warning */
        result = pstrdup(quote_identifier(result));
    } else {
        /* If OID doesn't match any database, return it numerically */
        result = palloc(NAMEDATALEN as Size) as *mut c_char;
        snprintf!(result, NAMEDATALEN as usize, "%u", dboid);
    }

    CStringGetDatum(result)
}

/*
 * regdatabaserecv - converts external binary format to regdatabase
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regdatabaserecv(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as oidrecv, so share code */
    oidrecv(fcinfo)
}

/*
 * regdatabasesend - converts regdatabase to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regdatabasesend(fcinfo: FunctionCallInfo) -> Datum {
    /* Exactly the same as oidsend, so share code */
    oidsend(fcinfo)
}

/*
 * text_regclass: convert text to regclass
 *
 * This could be replaced by CoerceViaIO, except that we need to treat
 * text-to-regclass as an implicit cast to support legacy forms of nextval()
 * and related functions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_regclass(fcinfo: FunctionCallInfo) -> Datum {
    let relname: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let result: Oid;
    let rv: *mut RangeVar;

    rv = makeRangeVarFromNameList(textToQualifiedNameList(relname));

    /* We might not even have permissions on this relation; don't lock it. */
    result = RangeVarGetRelid(rv, NoLock as LOCKMODE, false);

    ObjectIdGetDatum(result)
}

/*
 * Given a C string, parse it into a qualified-name list.
 *
 * If escontext is an ErrorSaveContext node, invalid input will be
 * reported there instead of being thrown, and we return NIL.
 * (NIL is not possible as a success return, since empty-input is an error.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn stringToQualifiedNameList(
    string: *const c_char,
    escontext: *mut Node,
) -> *mut List {
    pg_func!(stringToQualifiedNameList);
    let rawname: *mut c_char;
    let mut result: *mut List = NIL;
    /* uninitialized in the C; SplitIdentifierString() sets it */
    let mut namelist: *mut List = NIL;
    let mut l: *mut ListCell;

    /* We need a modifiable copy of the input string. */
    rawname = pstrdup(string);

    if !SplitIdentifierString(rawname, b'.' as c_char, &raw mut namelist) {
        ereturn!(
            escontext,
            NIL,
            errcode(ERRCODE_INVALID_NAME),
            errmsg!("invalid name syntax")
        );
    }

    if namelist == NIL {
        ereturn!(
            escontext,
            NIL,
            errcode(ERRCODE_INVALID_NAME),
            errmsg!("invalid name syntax")
        );
    }

    foreach!(l, namelist, {
        let curname: *mut c_char = *lfirst(l) as *mut c_char;

        result = lappend(result, makeString(pstrdup(curname)) as *mut c_void);
    });

    pfree(rawname as *mut c_void);
    list_free(namelist);

    result
}

/*****************************************************************************
 *	 SUPPORT ROUTINES														 *
 *****************************************************************************/

/*
 * Given a C string, see if it is all-digits (and not empty).
 * If so, convert directly to OID and return true.
 * If it is not all-digits, return false.
 *
 * If escontext is an ErrorSaveContext node, any error in oidin() will be
 * reported there instead of being thrown (but we still return true).
 */
unsafe fn parseNumericOid(string: *mut c_char, result: *mut Oid, escontext: *mut Node) -> bool {
    if *string.offset(0) >= b'0' as c_char
        && *string.offset(0) <= b'9' as c_char
        && strspn(string, c"0123456789".as_ptr()) == strlen(string)
    {
        /* uninitialized in the C; DirectInputFunctionCallSafe() sets it */
        let mut oid_datum: Datum = 0;

        /* We need not care here whether oidin() fails or not. */
        let _ = DirectInputFunctionCallSafe(
            Some(oidin),
            string,
            InvalidOid,
            -1,
            escontext,
            &raw mut oid_datum,
        );
        *result = DatumGetObjectId(oid_datum);
        return true;
    }

    /* Prevent uninitialized-variable warnings from stupider compilers. */
    *result = InvalidOid;
    false
}

/*
 * As above, but also accept "-" as meaning 0 (InvalidOid).
 */
unsafe fn parseDashOrOid(string: *mut c_char, result: *mut Oid, escontext: *mut Node) -> bool {
    /* '-' ? */
    if strcmp(string, c"-".as_ptr()) == 0 {
        *result = InvalidOid;
        return true;
    }

    /* Numeric OID? */
    parseNumericOid(string, result, escontext)
}

/*
 * Given a C string, parse it into a qualified function or operator name
 * followed by a parenthesized list of type names.  Reduce the
 * type names to an array of OIDs (returned into *nargs and *argtypes;
 * the argtypes array should be of size FUNC_MAX_ARGS).  The function or
 * operator name is returned to *names as a List of Strings.
 *
 * If allowNone is true, accept "NONE" and return it as InvalidOid (this is
 * for unary operators).
 *
 * Returns true on success, false on failure (the latter only possible
 * if escontext is an ErrorSaveContext node).
 */
unsafe fn parseNameAndArgTypes(
    string: *const c_char,
    allowNone: bool,
    names: *mut *mut List,
    nargs: *mut c_int,
    argtypes: *mut Oid,
    escontext: *mut Node,
) -> bool {
    pg_func!(parseNameAndArgTypes);
    let rawname: *mut c_char;
    let mut ptr: *mut c_char;
    let mut ptr2: *mut c_char;
    let mut typename: *mut c_char;
    let mut in_quote: bool;
    let mut had_comma: bool;
    let mut paren_count: c_int;
    /* uninitialized in the C; set on every path before use */
    let mut typeid: Oid = 0;
    let mut typmod: int32 = 0;

    /* We need a modifiable copy of the input string. */
    rawname = pstrdup(string);

    /* Scan to find the expected left paren; mustn't be quoted */
    in_quote = false;
    ptr = rawname;
    while *ptr != 0 {
        if *ptr == b'"' as c_char {
            in_quote = !in_quote;
        } else if *ptr == b'(' as c_char && !in_quote {
            break;
        }
        ptr = ptr.add(1);
    }
    if *ptr == b'\0' as c_char {
        ereturn!(
            escontext,
            false,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("expected a left parenthesis")
        );
    }

    /* Separate the name and parse it into a list */
    *ptr = b'\0' as c_char;
    ptr = ptr.add(1);
    *names = stringToQualifiedNameList(rawname, escontext);
    if *names == NIL {
        return false;
    }

    /* Check for the trailing right parenthesis and remove it */
    ptr2 = ptr.add(strlen(ptr));
    loop {
        ptr2 = ptr2.sub(1);
        if ptr2 <= ptr {
            break;
        }
        if !scanner_isspace(*ptr2) {
            break;
        }
    }
    if *ptr2 != b')' as c_char {
        ereturn!(
            escontext,
            false,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("expected a right parenthesis")
        );
    }

    *ptr2 = b'\0' as c_char;

    /* Separate the remaining string into comma-separated type names */
    *nargs = 0;
    had_comma = false;

    loop {
        /* allow leading whitespace */
        while scanner_isspace(*ptr) {
            ptr = ptr.add(1);
        }
        if *ptr == b'\0' as c_char {
            /* End of string.  Okay unless we had a comma before. */
            if had_comma {
                ereturn!(
                    escontext,
                    false,
                    errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                    errmsg!("expected a type name")
                );
            }
            break;
        }
        typename = ptr;
        /* Find end of type name --- end of string or comma */
        /* ... but not a quoted or parenthesized comma */
        in_quote = false;
        paren_count = 0;
        while *ptr != 0 {
            if *ptr == b'"' as c_char {
                in_quote = !in_quote;
            } else if *ptr == b',' as c_char && !in_quote && paren_count == 0 {
                break;
            } else if !in_quote {
                match *ptr as u8 {
                    b'(' | b'[' => {
                        paren_count += 1;
                    }
                    b')' | b']' => {
                        paren_count -= 1;
                    }
                    _ => {}
                }
            }
            ptr = ptr.add(1);
        }
        if in_quote || paren_count != 0 {
            ereturn!(
                escontext,
                false,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("improper type name")
            );
        }

        ptr2 = ptr;
        if *ptr == b',' as c_char {
            had_comma = true;
            *ptr = b'\0' as c_char;
            ptr = ptr.add(1);
        } else {
            had_comma = false;
            Assert!(*ptr == b'\0' as c_char);
        }
        /* Lop off trailing whitespace */
        loop {
            ptr2 = ptr2.sub(1);
            if ptr2 < typename {
                break;
            }
            if !scanner_isspace(*ptr2) {
                break;
            }
            *ptr2 = b'\0' as c_char;
        }

        if allowNone && pg_strcasecmp(typename, c"none".as_ptr()) == 0 {
            /* Special case for NONE */
            typeid = InvalidOid;
            typmod = -1;
        } else {
            /* Use full parser to resolve the type name */
            if !parseTypeString(typename, &raw mut typeid, &raw mut typmod, escontext) {
                return false;
            }
        }
        if *nargs >= FUNC_MAX_ARGS {
            ereturn!(
                escontext,
                false,
                errcode(ERRCODE_TOO_MANY_ARGUMENTS),
                errmsg!("too many arguments")
            );
        }

        *argtypes.offset(*nargs as isize) = typeid;
        *nargs += 1;
    }

    pfree(rawname as *mut c_void);

    true
}
