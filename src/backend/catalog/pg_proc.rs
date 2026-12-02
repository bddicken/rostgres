/*-------------------------------------------------------------------------
 *
 * pg_proc.rs
 *	  routines to support manipulation of the pg_proc relation
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/catalog/pg_proc.rs
 *
 * Ported from pg_proc.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_ulong, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::{null, null_mut};

use pg_sys::libc::{strcmp, strlen, strncmp};
use pg_sys::*;

pg_check_decl!(ProcedureCreate(
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _,
    _
));
pg_check_decl!(fmgr_internal_validator(_));
pg_check_decl!(fmgr_c_validator(_));
pg_check_decl!(fmgr_sql_validator(_));
pg_check_decl!(function_parse_error_transpose(_));
pg_check_decl!(oid_array_to_list(_));

#[repr(C)]
struct parse_error_callback_arg {
    proname: *mut c_char,
    prosrc: *mut c_char,
}

/* The C's layout, from sizeof and offsetof on the C struct (arm64). */
const _: () = assert!(size_of::<parse_error_callback_arg>() == 16);
const _: () = assert!(offset_of!(parse_error_callback_arg, prosrc) == 8);

/* ----------------------------------------------------------------
 *		ProcedureCreate
 *
 *	procedureName: string name of routine (proname)
 *	procNamespace: OID of namespace (pronamespace)
 *	replace: true to allow replacement of an existing pg_proc entry
 *	returnsSet: returns set? (proretset)
 *	returnType: OID of result type (prorettype)
 *	proowner: OID of owner role (proowner)
 *	languageObjectId: OID of function language (prolang)
 *	languageValidator: OID of validator function to apply, if any
 *	prosrc: string form of function definition (prosrc)
 *	probin: string form of binary reference, or NULL (probin)
 *	prosqlbody: Node tree of pre-parsed SQL body, or NULL (prosqlbody)
 *	prokind: function/aggregate/procedure/etc code (prokind)
 *	security_definer: security definer? (prosecdef)
 *	isLeakProof: leak proof? (proleakproof)
 *	isStrict: strict? (proisstrict)
 *	volatility: volatility code (provolatile)
 *	parallel: parallel safety code (proparallel)
 *	parameterTypes: input parameter types, as an oidvector (proargtypes)
 *	allParameterTypes: all parameter types, as an OID array (proallargtypes)
 *	parameterModes: parameter modes, as a "char" array (proargmodes)
 *	parameterNames: parameter names, as a text array (proargnames)
 *	parameterDefaults: defaults, as a List of Node trees (proargdefaults)
 *	trftypes: transformable type OIDs, as an OID array (protrftypes)
 *	trfoids: List of transform OIDs that routine should depend on
 *	proconfig: GUC set clauses, as a text array (proconfig)
 *	prosupport: OID of support function, if any (prosupport)
 *	procost: cost factor (procost)
 *	prorows: estimated output rows for a SRF (prorows)
 *
 * Note: allParameterTypes, parameterModes, parameterNames, trftypes, and proconfig
 * are either arrays of the proper types or NULL.  We declare them Datum,
 * not "ArrayType *", to avoid importing array.h into pg_proc.h.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)] /* the C's signature */
pub unsafe extern "C" fn ProcedureCreate(
    procedureName: *const c_char,
    procNamespace: Oid,
    replace: bool,
    returnsSet: bool,
    returnType: Oid,
    proowner: Oid,
    languageObjectId: Oid,
    languageValidator: Oid,
    prosrc: *const c_char,
    probin: *const c_char,
    prosqlbody: *mut Node,
    prokind: c_char,
    security_definer: bool,
    isLeakProof: bool,
    isStrict: bool,
    volatility: c_char,
    parallel: c_char,
    parameterTypes: *mut oidvector,
    allParameterTypes: Datum,
    parameterModes: Datum,
    parameterNames: Datum,
    parameterDefaults: *mut List,
    trftypes: Datum,
    trfoids: *mut List,
    proconfig: Datum,
    prosupport: Oid,
    procost: float4,
    prorows: float4,
) -> ObjectAddress {
    pg_func!(ProcedureCreate);
    let retval: Oid;
    let parameterCount: c_int;
    let allParamCount: c_int;
    let allParams: *mut Oid;
    let mut paramModes: *mut c_char = null_mut();
    let mut variadicType: Oid = InvalidOid;
    let mut proacl: *mut Acl = null_mut();
    let rel: Relation;
    let tup: HeapTuple;
    let oldtup: HeapTuple;
    let mut nulls: [bool; Natts_pg_proc as usize] = [false; Natts_pg_proc as usize];
    let mut values: [Datum; Natts_pg_proc as usize] = [0; Natts_pg_proc as usize];
    let mut replaces: [bool; Natts_pg_proc as usize] = [false; Natts_pg_proc as usize];
    let mut procname = MaybeUninit::<NameData>::uninit();
    let tupDesc: TupleDesc;
    let is_update: bool;
    let mut myself = MaybeUninit::<ObjectAddress>::uninit();
    let mut referenced = MaybeUninit::<ObjectAddress>::uninit();
    let mut temp_object = MaybeUninit::<ObjectAddress>::uninit();
    let mut detailmsg: *mut c_char;
    let mut i: c_int;
    let addrs: *mut ObjectAddresses;

    /*
     * sanity checks
     */
    Assert!(!prosrc.is_null());

    parameterCount = (*parameterTypes).dim1;
    if parameterCount < 0 || parameterCount > FUNC_MAX_ARGS {
        ereport!(
            ERROR,
            errcode(ERRCODE_TOO_MANY_ARGUMENTS),
            errmsg_plural!(
                "functions cannot have more than %d argument",
                "functions cannot have more than %d arguments",
                FUNC_MAX_ARGS as c_ulong,
                FUNC_MAX_ARGS
            )
        );
    }
    /* note: the above is correct, we do NOT count output arguments */

    /* Deconstruct array inputs */
    if allParameterTypes != PointerGetDatum(null::<c_void>()) {
        /*
         * We expect the array to be a 1-D OID array; verify that. We don't
         * need to use deconstruct_array() since the array data is just going
         * to look like a C array of OID values.
         */
        let allParamArray: *mut ArrayType = DatumGetPointer(allParameterTypes) as *mut ArrayType;

        allParamCount = *ARR_DIMS(allParamArray).add(0);
        if ARR_NDIM(allParamArray) != 1
            || allParamCount <= 0
            || ARR_HASNULL(allParamArray)
            || ARR_ELEMTYPE(allParamArray) != OIDOID as Oid
        {
            elog!(ERROR, "allParameterTypes is not a 1-D Oid array");
        }
        allParams = ARR_DATA_PTR(allParamArray) as *mut Oid;
        Assert!(allParamCount >= parameterCount);
        /* we assume caller got the contents right */
    } else {
        allParamCount = parameterCount;
        allParams = (*parameterTypes).values.as_mut_ptr();
    }

    if parameterModes != PointerGetDatum(null::<c_void>()) {
        /*
         * We expect the array to be a 1-D CHAR array; verify that. We don't
         * need to use deconstruct_array() since the array data is just going
         * to look like a C array of char values.
         */
        let modesArray: *mut ArrayType = DatumGetPointer(parameterModes) as *mut ArrayType;

        if ARR_NDIM(modesArray) != 1
            || *ARR_DIMS(modesArray).add(0) != allParamCount
            || ARR_HASNULL(modesArray)
            || ARR_ELEMTYPE(modesArray) != CHAROID as Oid
        {
            elog!(ERROR, "parameterModes is not a 1-D char array");
        }
        paramModes = ARR_DATA_PTR(modesArray);
    }

    /*
     * Do not allow polymorphic return type unless there is a polymorphic
     * input argument that we can use to deduce the actual return type.
     */
    detailmsg = check_valid_polymorphic_signature(
        returnType,
        (*parameterTypes).values.as_ptr(),
        parameterCount,
    );
    if !detailmsg.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
            errmsg!("cannot determine result data type"),
            errdetail_internal!("%s", detailmsg)
        );
    }

    /*
     * Also, do not allow return type INTERNAL unless at least one input
     * argument is INTERNAL.
     */
    detailmsg = check_valid_internal_signature(
        returnType,
        (*parameterTypes).values.as_ptr(),
        parameterCount,
    );
    if !detailmsg.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
            errmsg!("unsafe use of pseudo-type \"internal\""),
            errdetail_internal!("%s", detailmsg)
        );
    }

    /*
     * Apply the same tests to any OUT arguments.
     */
    if allParameterTypes != PointerGetDatum(null::<c_void>()) {
        i = 0;
        while i < allParamCount {
            if paramModes.is_null()
                || *paramModes.add(i as usize) == PROARGMODE_IN as c_char
                || *paramModes.add(i as usize) == PROARGMODE_VARIADIC as c_char
            {
                i += 1;
                continue; /* ignore input-only params */
            }

            detailmsg = check_valid_polymorphic_signature(
                *allParams.add(i as usize),
                (*parameterTypes).values.as_ptr(),
                parameterCount,
            );
            if !detailmsg.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                    errmsg!("cannot determine result data type"),
                    errdetail_internal!("%s", detailmsg)
                );
            }
            detailmsg = check_valid_internal_signature(
                *allParams.add(i as usize),
                (*parameterTypes).values.as_ptr(),
                parameterCount,
            );
            if !detailmsg.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                    errmsg!("unsafe use of pseudo-type \"internal\""),
                    errdetail_internal!("%s", detailmsg)
                );
            }
            i += 1;
        }
    }

    /* Identify variadic argument type, if any */
    if !paramModes.is_null() {
        /*
         * Only the last input parameter can be variadic; if it is, save its
         * element type.  Errors here are just elog since caller should have
         * checked this already.
         */
        i = 0;
        while i < allParamCount {
            match *paramModes.add(i as usize) as u8 {
                PROARGMODE_IN | PROARGMODE_INOUT => {
                    if OidIsValid(variadicType) {
                        elog!(ERROR, "variadic parameter must be last");
                    }
                }
                PROARGMODE_OUT => {
                    if OidIsValid(variadicType) && prokind == PROKIND_PROCEDURE as c_char {
                        elog!(ERROR, "variadic parameter must be last");
                    }
                }
                PROARGMODE_TABLE => { /* okay */ }
                PROARGMODE_VARIADIC => {
                    if OidIsValid(variadicType) {
                        elog!(ERROR, "variadic parameter must be last");
                    }
                    match *allParams.add(i as usize) {
                        x if x == ANYOID as Oid => {
                            variadicType = ANYOID as Oid;
                        }
                        x if x == ANYARRAYOID as Oid => {
                            variadicType = ANYELEMENTOID as Oid;
                        }
                        x if x == ANYCOMPATIBLEARRAYOID as Oid => {
                            variadicType = ANYCOMPATIBLEOID as Oid;
                        }
                        _ => {
                            variadicType = get_element_type(*allParams.add(i as usize));
                            if !OidIsValid(variadicType) {
                                elog!(ERROR, "variadic parameter is not an array");
                            }
                        }
                    }
                }
                _ => {
                    elog!(
                        ERROR,
                        "invalid parameter mode '%c'",
                        *paramModes.add(i as usize) as c_int
                    );
                }
            }
            i += 1;
        }
    }

    /*
     * All seems OK; prepare the data to be inserted into pg_proc.
     */

    i = 0;
    while i < Natts_pg_proc {
        nulls[i as usize] = false;
        values[i as usize] = 0 as Datum;
        replaces[i as usize] = true;
        i += 1;
    }

    namestrcpy(procname.as_mut_ptr(), procedureName);
    values[(Anum_pg_proc_proname - 1) as usize] = NameGetDatum(procname.as_ptr());
    values[(Anum_pg_proc_pronamespace - 1) as usize] = ObjectIdGetDatum(procNamespace);
    values[(Anum_pg_proc_proowner - 1) as usize] = ObjectIdGetDatum(proowner);
    values[(Anum_pg_proc_prolang - 1) as usize] = ObjectIdGetDatum(languageObjectId);
    values[(Anum_pg_proc_procost - 1) as usize] = Float4GetDatum(procost);
    values[(Anum_pg_proc_prorows - 1) as usize] = Float4GetDatum(prorows);
    values[(Anum_pg_proc_provariadic - 1) as usize] = ObjectIdGetDatum(variadicType);
    values[(Anum_pg_proc_prosupport - 1) as usize] = ObjectIdGetDatum(prosupport);
    values[(Anum_pg_proc_prokind - 1) as usize] = CharGetDatum(prokind);
    values[(Anum_pg_proc_prosecdef - 1) as usize] = BoolGetDatum(security_definer);
    values[(Anum_pg_proc_proleakproof - 1) as usize] = BoolGetDatum(isLeakProof);
    values[(Anum_pg_proc_proisstrict - 1) as usize] = BoolGetDatum(isStrict);
    values[(Anum_pg_proc_proretset - 1) as usize] = BoolGetDatum(returnsSet);
    values[(Anum_pg_proc_provolatile - 1) as usize] = CharGetDatum(volatility);
    values[(Anum_pg_proc_proparallel - 1) as usize] = CharGetDatum(parallel);
    values[(Anum_pg_proc_pronargs - 1) as usize] = UInt16GetDatum(parameterCount as uint16);
    values[(Anum_pg_proc_pronargdefaults - 1) as usize] =
        UInt16GetDatum(list_length(parameterDefaults) as uint16);
    values[(Anum_pg_proc_prorettype - 1) as usize] = ObjectIdGetDatum(returnType);
    values[(Anum_pg_proc_proargtypes - 1) as usize] = PointerGetDatum(parameterTypes);
    if allParameterTypes != PointerGetDatum(null::<c_void>()) {
        values[(Anum_pg_proc_proallargtypes - 1) as usize] = allParameterTypes;
    } else {
        nulls[(Anum_pg_proc_proallargtypes - 1) as usize] = true;
    }
    if parameterModes != PointerGetDatum(null::<c_void>()) {
        values[(Anum_pg_proc_proargmodes - 1) as usize] = parameterModes;
    } else {
        nulls[(Anum_pg_proc_proargmodes - 1) as usize] = true;
    }
    if parameterNames != PointerGetDatum(null::<c_void>()) {
        values[(Anum_pg_proc_proargnames - 1) as usize] = parameterNames;
    } else {
        nulls[(Anum_pg_proc_proargnames - 1) as usize] = true;
    }
    if parameterDefaults != NIL {
        values[(Anum_pg_proc_proargdefaults - 1) as usize] =
            CStringGetTextDatum(nodeToString(parameterDefaults as *const c_void));
    } else {
        nulls[(Anum_pg_proc_proargdefaults - 1) as usize] = true;
    }
    if trftypes != PointerGetDatum(null::<c_void>()) {
        values[(Anum_pg_proc_protrftypes - 1) as usize] = trftypes;
    } else {
        nulls[(Anum_pg_proc_protrftypes - 1) as usize] = true;
    }
    values[(Anum_pg_proc_prosrc - 1) as usize] = CStringGetTextDatum(prosrc);
    if !probin.is_null() {
        values[(Anum_pg_proc_probin - 1) as usize] = CStringGetTextDatum(probin);
    } else {
        nulls[(Anum_pg_proc_probin - 1) as usize] = true;
    }
    if !prosqlbody.is_null() {
        values[(Anum_pg_proc_prosqlbody - 1) as usize] =
            CStringGetTextDatum(nodeToString(prosqlbody as *const c_void));
    } else {
        nulls[(Anum_pg_proc_prosqlbody - 1) as usize] = true;
    }
    if proconfig != PointerGetDatum(null::<c_void>()) {
        values[(Anum_pg_proc_proconfig - 1) as usize] = proconfig;
    } else {
        nulls[(Anum_pg_proc_proconfig - 1) as usize] = true;
    }
    /* proacl will be determined later */

    rel = table_open(ProcedureRelationId as Oid, RowExclusiveLock);
    tupDesc = RelationGetDescr(rel);

    /* Check for pre-existing definition */
    oldtup = SearchSysCache3(
        PROCNAMEARGSNSP,
        PointerGetDatum(procedureName),
        PointerGetDatum(parameterTypes),
        ObjectIdGetDatum(procNamespace),
    );

    if HeapTupleIsValid(oldtup) {
        /* There is one; okay to replace it? */
        let oldproc: Form_pg_proc = GETSTRUCT(oldtup) as Form_pg_proc;
        let proargnames: Datum;
        let mut isnull: bool = false;
        let dropcmd: *const c_char;

        if !replace {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_FUNCTION),
                errmsg!(
                    "function \"%s\" already exists with same argument types",
                    procedureName
                )
            );
        }

        /*
         * The row-locking on the pg_proc row is generally enough protection
         * from concurrently DROPping the function, but acquire a heavy-weight
         * lock on the function anyway, so that other DDL commands that depend
         * on the details of the function can prevent the function from being
         * concurrently modified.  And you get nicer error message on
         * conflicting ALTER FUNCTION commands than "row concurrently
         * updated".
         */
        LockDatabaseObject(
            ProcedureRelationId as Oid,
            (*oldproc).oid,
            0,
            AccessExclusiveLock,
        );

        if !object_ownercheck(ProcedureRelationId as Oid, (*oldproc).oid, proowner) {
            aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_FUNCTION, procedureName);
        }

        /* Not okay to change routine kind */
        if (*oldproc).prokind != prokind {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("cannot change routine kind"),
                if (*oldproc).prokind == PROKIND_AGGREGATE as c_char {
                    errdetail!("\"%s\" is an aggregate function.", procedureName)
                } else if (*oldproc).prokind == PROKIND_FUNCTION as c_char {
                    errdetail!("\"%s\" is a function.", procedureName)
                } else if (*oldproc).prokind == PROKIND_PROCEDURE as c_char {
                    errdetail!("\"%s\" is a procedure.", procedureName)
                } else if (*oldproc).prokind == PROKIND_WINDOW as c_char {
                    errdetail!("\"%s\" is a window function.", procedureName)
                } else {
                    0
                }
            );
        }

        dropcmd = if prokind == PROKIND_PROCEDURE as c_char {
            c"DROP PROCEDURE".as_ptr()
        } else if prokind == PROKIND_AGGREGATE as c_char {
            c"DROP AGGREGATE".as_ptr()
        } else {
            c"DROP FUNCTION".as_ptr()
        };

        /*
         * Not okay to change the return type of the existing proc, since
         * existing rules, views, etc may depend on the return type.
         *
         * In case of a procedure, a changing return type means that whether
         * the procedure has output parameters was changed.  Since there is no
         * user visible return type, we produce a more specific error message.
         */
        if returnType != (*oldproc).prorettype || returnsSet != (*oldproc).proretset {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                if prokind == PROKIND_PROCEDURE as c_char {
                    errmsg!("cannot change whether a procedure has output parameters")
                } else {
                    errmsg!("cannot change return type of existing function")
                },
                /*
                 * translator: first %s is DROP FUNCTION, DROP PROCEDURE, or DROP
                 * AGGREGATE
                 */
                errhint!(
                    "Use %s %s first.",
                    dropcmd,
                    format_procedure((*oldproc).oid)
                )
            );
        }

        /*
         * If it returns RECORD, check for possible change of record type
         * implied by OUT parameters
         */
        if returnType == RECORDOID as Oid {
            let olddesc: TupleDesc;
            let newdesc: TupleDesc;

            olddesc = build_function_result_tupdesc_t(oldtup);
            newdesc = build_function_result_tupdesc_d(
                prokind,
                allParameterTypes,
                parameterModes,
                parameterNames,
            );
            if olddesc.is_null() && newdesc.is_null() {
                /* ok, both are runtime-defined RECORDs */
            } else if olddesc.is_null() || newdesc.is_null() || !equalRowTypes(olddesc, newdesc) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                    errmsg!("cannot change return type of existing function"),
                    errdetail!("Row type defined by OUT parameters is different."),
                    /* translator: first %s is DROP FUNCTION or DROP PROCEDURE */
                    errhint!(
                        "Use %s %s first.",
                        dropcmd,
                        format_procedure((*oldproc).oid)
                    )
                );
            }
        }

        /*
         * If there were any named input parameters, check to make sure the
         * names have not been changed, as this could break existing calls. We
         * allow adding names to formerly unnamed parameters, though.
         */
        proargnames = SysCacheGetAttr(
            PROCNAMEARGSNSP,
            oldtup,
            Anum_pg_proc_proargnames as AttrNumber,
            &raw mut isnull,
        );
        if !isnull {
            let mut proargmodes: Datum;
            let mut old_arg_names: *mut *mut c_char = null_mut();
            let mut new_arg_names: *mut *mut c_char = null_mut();
            let n_old_arg_names: c_int;
            let n_new_arg_names: c_int;
            let mut j: c_int;

            proargmodes = SysCacheGetAttr(
                PROCNAMEARGSNSP,
                oldtup,
                Anum_pg_proc_proargmodes as AttrNumber,
                &raw mut isnull,
            );
            if isnull {
                proargmodes = PointerGetDatum(null::<c_void>()); /* just to be sure */
            }

            n_old_arg_names =
                get_func_input_arg_names(proargnames, proargmodes, &raw mut old_arg_names);
            n_new_arg_names =
                get_func_input_arg_names(parameterNames, parameterModes, &raw mut new_arg_names);
            j = 0;
            while j < n_old_arg_names {
                if (*old_arg_names.add(j as usize)).is_null() {
                    j += 1;
                    continue;
                }
                if j >= n_new_arg_names
                    || (*new_arg_names.add(j as usize)).is_null()
                    || strcmp(
                        *old_arg_names.add(j as usize),
                        *new_arg_names.add(j as usize),
                    ) != 0
                {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                        errmsg!(
                            "cannot change name of input parameter \"%s\"",
                            *old_arg_names.add(j as usize)
                        ),
                        /* translator: first %s is DROP FUNCTION or DROP PROCEDURE */
                        errhint!(
                            "Use %s %s first.",
                            dropcmd,
                            format_procedure((*oldproc).oid)
                        )
                    );
                }
                j += 1;
            }
        }

        /*
         * If there are existing defaults, check compatibility: redefinition
         * must not remove any defaults nor change their types.  (Removing a
         * default might cause a function to fail to satisfy an existing call.
         * Changing type would only be possible if the associated parameter is
         * polymorphic, and in such cases a change of default type might alter
         * the resolved output type of existing calls.)
         */
        if (*oldproc).pronargdefaults != 0 {
            let proargdefaults: Datum;
            let oldDefaults: *mut List;
            let mut oldlc: *mut ListCell;
            let mut newlc: *mut ListCell;

            if list_length(parameterDefaults) < (*oldproc).pronargdefaults as c_int {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                    errmsg!("cannot remove parameter defaults from existing function"),
                    /* translator: first %s is DROP FUNCTION or DROP PROCEDURE */
                    errhint!(
                        "Use %s %s first.",
                        dropcmd,
                        format_procedure((*oldproc).oid)
                    )
                );
            }

            proargdefaults = SysCacheGetAttrNotNull(
                PROCNAMEARGSNSP,
                oldtup,
                Anum_pg_proc_proargdefaults as AttrNumber,
            );
            oldDefaults =
                castNode::<List, c_void>(T_List, stringToNode(TextDatumGetCString(proargdefaults)));
            Assert!(list_length(oldDefaults) == (*oldproc).pronargdefaults as c_int);

            /* new list can have more defaults than old, advance over 'em */
            newlc = list_nth_cell(
                parameterDefaults,
                list_length(parameterDefaults) - (*oldproc).pronargdefaults as c_int,
            );

            foreach!(oldlc, oldDefaults, {
                let oldDef: *mut Node = *lfirst(oldlc) as *mut Node;
                let newDef: *mut Node = *lfirst(newlc) as *mut Node;

                if exprType(oldDef) != exprType(newDef) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                        errmsg!("cannot change data type of existing parameter default value"),
                        /* translator: first %s is DROP FUNCTION or DROP PROCEDURE */
                        errhint!(
                            "Use %s %s first.",
                            dropcmd,
                            format_procedure((*oldproc).oid)
                        )
                    );
                }
                newlc = lnext(parameterDefaults, newlc);
            });
        }

        /*
         * Do not change existing oid, ownership or permissions, either.  Note
         * dependency-update code below has to agree with this decision.
         */
        replaces[(Anum_pg_proc_oid - 1) as usize] = false;
        replaces[(Anum_pg_proc_proowner - 1) as usize] = false;
        replaces[(Anum_pg_proc_proacl - 1) as usize] = false;

        /* Okay, do it... */
        tup = heap_modify_tuple(
            oldtup,
            tupDesc,
            values.as_ptr(),
            nulls.as_ptr(),
            replaces.as_ptr(),
        );
        CatalogTupleUpdate(rel, &raw mut (*tup).t_self, tup);

        ReleaseSysCache(oldtup);
        is_update = true;
    } else {
        /* Creating a new procedure */
        let newOid: Oid;

        /* First, get default permissions and set up proacl */
        proacl = get_user_default_acl(OBJECT_FUNCTION, proowner, procNamespace);
        if !proacl.is_null() {
            values[(Anum_pg_proc_proacl - 1) as usize] = PointerGetDatum(proacl);
        } else {
            nulls[(Anum_pg_proc_proacl - 1) as usize] = true;
        }

        newOid = GetNewOidWithIndex(
            rel,
            ProcedureOidIndexId as Oid,
            Anum_pg_proc_oid as AttrNumber,
        );
        values[(Anum_pg_proc_oid - 1) as usize] = ObjectIdGetDatum(newOid);
        tup = heap_form_tuple(tupDesc, values.as_ptr(), nulls.as_ptr());
        CatalogTupleInsert(rel, tup);
        is_update = false;
    }

    retval = (*(GETSTRUCT(tup) as Form_pg_proc)).oid;

    /*
     * Create dependencies for the new function.  If we are updating an
     * existing function, first delete any existing pg_depend entries.
     * (However, since we are not changing ownership or permissions, the
     * shared dependencies do *not* need to change, and we leave them alone.)
     */
    if is_update {
        deleteDependencyRecordsFor(ProcedureRelationId as Oid, retval, true);
    }

    addrs = new_object_addresses();

    ObjectAddressSet(myself.as_mut_ptr(), ProcedureRelationId as Oid, retval);

    /* dependency on namespace */
    ObjectAddressSet(
        referenced.as_mut_ptr(),
        NamespaceRelationId as Oid,
        procNamespace,
    );
    add_exact_object_address(referenced.as_ptr(), addrs);

    /* dependency on implementation language */
    ObjectAddressSet(
        referenced.as_mut_ptr(),
        LanguageRelationId as Oid,
        languageObjectId,
    );
    add_exact_object_address(referenced.as_ptr(), addrs);

    /* dependency on return type */
    ObjectAddressSet(referenced.as_mut_ptr(), TypeRelationId as Oid, returnType);
    add_exact_object_address(referenced.as_ptr(), addrs);

    /* dependency on parameter types */
    i = 0;
    while i < allParamCount {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            TypeRelationId as Oid,
            *allParams.add(i as usize),
        );
        add_exact_object_address(referenced.as_ptr(), addrs);
        i += 1;
    }

    /* dependency on transforms, if any */
    foreach_oid!(transformid, transformid__state, trfoids, {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            TransformRelationId as Oid,
            transformid,
        );
        add_exact_object_address(referenced.as_ptr(), addrs);
    });

    /* dependency on support function, if any */
    if OidIsValid(prosupport) {
        ObjectAddressSet(
            referenced.as_mut_ptr(),
            ProcedureRelationId as Oid,
            prosupport,
        );
        add_exact_object_address(referenced.as_ptr(), addrs);
    }

    /* dependencies appearing in new-style SQL routine body */
    if languageObjectId == SQLlanguageId as Oid && !prosqlbody.is_null() {
        CheckUsageOnTypesInExpr(prosqlbody, NIL, GetUserId());
        collectDependenciesOfExpr(addrs, prosqlbody, NIL);
    }

    /* dependency on parameter default expressions */
    if !parameterDefaults.is_null() {
        CheckUsageOnTypesInExpr(parameterDefaults as *mut Node, NIL, GetUserId());
        collectDependenciesOfExpr(addrs, parameterDefaults as *mut Node, NIL);
    }

    /*
     * Now that we have all the normal dependencies, thumb through them and
     * warn if any are to temporary objects.  This informs the user if their
     * supposedly non-temp function will silently go away at session exit, due
     * to a dependency on a temp object.  However, do not complain when a
     * function created in our own pg_temp namespace refers to other objects
     * in that namespace, since then they'll have similar lifespans anyway.
     */
    if find_temp_object(
        addrs,
        isTempNamespace(procNamespace),
        temp_object.as_mut_ptr(),
    ) {
        ereport!(
            NOTICE,
            errmsg!(
                "function \"%s\" will be effectively temporary",
                procedureName
            ),
            errdetail!(
                "It depends on temporary %s.",
                getObjectDescription(temp_object.as_ptr(), false)
            )
        );
    }

    /*
     * Now record all normal dependencies at once.  This will also remove any
     * duplicates in the list.  (Role and extension dependencies are handled
     * separately below.  Role dependencies would have to be separate anyway
     * since they are shared dependencies.  An extension dependency could be
     * folded into the addrs list, but pg_depend.c doesn't make that easy, and
     * it won't duplicate anything we've collected so far anyway.)
     */
    record_object_address_dependencies(myself.as_ptr(), addrs, DEPENDENCY_NORMAL);

    free_object_addresses(addrs);

    /* dependency on owner */
    if !is_update {
        recordDependencyOnOwner(ProcedureRelationId as Oid, retval, proowner);
    }

    /* dependency on any roles mentioned in ACL */
    if !is_update {
        recordDependencyOnNewAcl(ProcedureRelationId as Oid, retval, 0, proowner, proacl);
    }

    /* dependency on extension */
    recordDependencyOnCurrentExtension(myself.as_ptr(), is_update);

    heap_freetuple(tup);

    /* Post creation hook for new function */
    InvokeObjectPostCreateHook(ProcedureRelationId as Oid, retval, 0);

    table_close(rel, RowExclusiveLock);

    /* Verify function body */
    if OidIsValid(languageValidator) {
        let mut set_items: *mut ArrayType = null_mut();
        let mut save_nestlevel: c_int = 0;

        /* Advance command counter so new tuple can be seen by validator */
        CommandCounterIncrement();

        /*
         * Set per-function configuration parameters so that the validation is
         * done with the environment the function expects.  However, if
         * check_function_bodies is off, we don't do this, because that would
         * create dump ordering hazards that pg_dump doesn't know how to deal
         * with.  (For example, a SET clause might refer to a not-yet-created
         * text search configuration.)	This means that the validator
         * shouldn't complain about anything that might depend on a GUC
         * parameter when check_function_bodies is off.
         */
        if check_function_bodies {
            set_items = DatumGetPointer(proconfig) as *mut ArrayType;
            if !set_items.is_null() {
                /* Need a new GUC nesting level */
                save_nestlevel = NewGUCNestLevel();
                ProcessGUCArray(
                    set_items,
                    if superuser() { PGC_SUSET } else { PGC_USERSET },
                    PGC_S_SESSION,
                    GUC_ACTION_SAVE,
                );
            }
        }

        OidFunctionCall1(languageValidator, ObjectIdGetDatum(retval));

        if !set_items.is_null() {
            AtEOXact_GUC(true, save_nestlevel);
        }
    }

    /* ensure that stats are dropped if transaction aborts */
    if !is_update {
        pgstat_create_function(retval);
    }

    myself.assume_init()
}

/*
 * Validator for internal functions
 *
 * Check that the given internal function name (the "prosrc" value) is
 * a known builtin function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fmgr_internal_validator(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(fmgr_internal_validator);
    let funcoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let tuple: HeapTuple;
    let tmp: Datum;
    let prosrc: *mut c_char;

    if !CheckFunctionValidatorAccess((*(*fcinfo).flinfo).fn_oid, funcoid) {
        /* PG_RETURN_VOID() */
        return 0 as Datum;
    }

    /*
     * We do not honor check_function_bodies since it's unlikely the function
     * name will be found later if it isn't there now.
     */

    tuple = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcoid));
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "cache lookup failed for function %u", funcoid);
    }

    tmp = SysCacheGetAttrNotNull(PROCOID, tuple, Anum_pg_proc_prosrc as AttrNumber);
    prosrc = TextDatumGetCString(tmp);

    if fmgr_internal_function(prosrc) == InvalidOid {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!("there is no built-in function named \"%s\"", prosrc)
        );
    }

    ReleaseSysCache(tuple);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * Validator for C language functions
 *
 * Make sure that the library file exists, is loadable, and contains
 * the specified link symbol. Also check for a valid function
 * information record.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fmgr_c_validator(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(fmgr_c_validator);
    let funcoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let mut libraryhandle: *mut c_void = null_mut();
    let tuple: HeapTuple;
    let mut tmp: Datum;
    let prosrc: *mut c_char;
    let probin: *mut c_char;

    if !CheckFunctionValidatorAccess((*(*fcinfo).flinfo).fn_oid, funcoid) {
        /* PG_RETURN_VOID() */
        return 0 as Datum;
    }

    /*
     * It'd be most consistent to skip the check if !check_function_bodies,
     * but the purpose of that switch is to be helpful for pg_dump loading,
     * and for pg_dump loading it's much better if we *do* check.
     */

    tuple = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcoid));
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "cache lookup failed for function %u", funcoid);
    }

    tmp = SysCacheGetAttrNotNull(PROCOID, tuple, Anum_pg_proc_prosrc as AttrNumber);
    prosrc = TextDatumGetCString(tmp);

    tmp = SysCacheGetAttrNotNull(PROCOID, tuple, Anum_pg_proc_probin as AttrNumber);
    probin = TextDatumGetCString(tmp);

    let _ = load_external_function(probin, prosrc, true, &raw mut libraryhandle);
    let _ = fetch_finfo_record(libraryhandle, prosrc);

    ReleaseSysCache(tuple);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * Validator for SQL language functions
 *
 * Parse it here in order to be sure that it contains no syntax errors.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fmgr_sql_validator(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(fmgr_sql_validator);
    let funcoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let tuple: HeapTuple;
    let proc_: Form_pg_proc;
    let raw_parsetree_list: *mut List;
    let mut querytree_list: *mut List;
    let mut lc: *mut ListCell;
    let mut isnull: bool = false;
    let mut tmp: Datum;
    let prosrc: *mut c_char;
    /* uninitialized in the C */
    let mut callback_arg: parse_error_callback_arg = core::mem::zeroed();
    /* uninitialized in the C */
    let mut sqlerrcontext: ErrorContextCallback = core::mem::zeroed();
    let mut haspolyarg: bool;
    let mut argtypes: *mut Oid = null_mut();
    let mut argnames: *mut *mut c_char = null_mut();
    let mut argmodes: *mut c_char = null_mut();
    let numargs: c_int;
    let mut i: c_int;

    if !CheckFunctionValidatorAccess((*(*fcinfo).flinfo).fn_oid, funcoid) {
        /* PG_RETURN_VOID() */
        return 0 as Datum;
    }

    tuple = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcoid));
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "cache lookup failed for function %u", funcoid);
    }
    proc_ = GETSTRUCT(tuple) as Form_pg_proc;

    /* Disallow pseudotype result */
    /* except for RECORD, VOID, or polymorphic */
    if get_typtype((*proc_).prorettype) == TYPTYPE_PSEUDO as c_char
        && (*proc_).prorettype != RECORDOID as Oid
        && (*proc_).prorettype != VOIDOID as Oid
        && !IsPolymorphicType((*proc_).prorettype)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
            errmsg!(
                "SQL functions cannot return type %s",
                format_type_be((*proc_).prorettype)
            )
        );
    }

    /* Disallow pseudotypes in arguments (either IN or OUT) */
    /* except for polymorphic, or RECORD/RECORD[] as an output column type */
    haspolyarg = false;
    numargs = get_func_arg_info(
        tuple,
        &raw mut argtypes,
        &raw mut argnames,
        &raw mut argmodes,
    );
    i = 0;
    while i < numargs {
        let argmode: c_char = if !argmodes.is_null() {
            *argmodes.add(i as usize)
        } else {
            PROARGMODE_IN as c_char
        };

        if get_typtype(*argtypes.add(i as usize)) != TYPTYPE_PSEUDO as c_char {
            i += 1;
            continue;
        }

        if IsPolymorphicType(*argtypes.add(i as usize)) {
            haspolyarg = true;
            i += 1;
            continue;
        }

        if (*argtypes.add(i as usize) == RECORDOID as Oid
            || *argtypes.add(i as usize) == RECORDARRAYOID as Oid)
            && (argmode == PROARGMODE_OUT as c_char || argmode == PROARGMODE_TABLE as c_char)
        {
            i += 1;
            continue;
        }

        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
            errmsg!(
                "SQL functions cannot have arguments of type %s",
                format_type_be(*argtypes.add(i as usize))
            )
        );
    }

    /* Postpone body checks if !check_function_bodies */
    if check_function_bodies {
        tmp = SysCacheGetAttrNotNull(PROCOID, tuple, Anum_pg_proc_prosrc as AttrNumber);
        prosrc = TextDatumGetCString(tmp);

        /*
         * Setup error traceback support for ereport().
         */
        callback_arg.proname = NameStr(&raw const (*proc_).proname);
        callback_arg.prosrc = prosrc;

        sqlerrcontext.callback = Some(sql_function_parse_error_callback);
        sqlerrcontext.arg = &raw mut callback_arg as *mut c_void;
        sqlerrcontext.previous = error_context_stack;
        error_context_stack = &raw mut sqlerrcontext;

        /* If we have prosqlbody, pay attention to that not prosrc */
        tmp = SysCacheGetAttr(
            PROCOID,
            tuple,
            Anum_pg_proc_prosqlbody as AttrNumber,
            &raw mut isnull,
        );
        if !isnull {
            let n: *mut Node;
            let stored_query_list: *mut List;

            n = stringToNode(TextDatumGetCString(tmp)) as *mut Node;
            if IsA(n, T_List) {
                stored_query_list = *linitial(castNode::<List, Node>(T_List, n)) as *mut List;
            } else {
                stored_query_list = list_make1(n);
            }

            querytree_list = NIL;
            foreach!(lc, stored_query_list, {
                let parsetree: *mut Query = lfirst_node::<Query>(T_Query, lc);
                let querytree_sublist: *mut List;

                /*
                 * Typically, we'd have acquired locks already while parsing
                 * the body of the CREATE FUNCTION command.  However, a
                 * validator function cannot assume that it's only called in
                 * that context.
                 */
                AcquireRewriteLocks(parsetree, true, false);
                querytree_sublist = pg_rewrite_query(parsetree);
                querytree_list = lappend(querytree_list, querytree_sublist as *mut c_void);
            });
        } else {
            /*
             * We can't do full prechecking of the function definition if
             * there are any polymorphic input types, because actual datatypes
             * of expression results will be unresolvable.  The check will be
             * done at runtime instead.
             *
             * We can run the text through the raw parser though; this will at
             * least catch silly syntactic errors.
             */
            raw_parsetree_list = pg_parse_query(prosrc);
            querytree_list = NIL;

            if !haspolyarg {
                /*
                 * OK to do full precheck: analyze and rewrite the queries,
                 * then verify the result type.
                 */
                let pinfo: SQLFunctionParseInfoPtr;

                /* But first, set up parameter information */
                pinfo = prepare_sql_fn_parse_info(tuple, null_mut(), InvalidOid);

                foreach!(lc, raw_parsetree_list, {
                    let parsetree: *mut RawStmt = lfirst_node::<RawStmt>(T_RawStmt, lc);
                    let querytree_sublist: *mut List;

                    querytree_sublist = pg_analyze_and_rewrite_withcb(
                        parsetree,
                        prosrc,
                        /*
                         * (ParserSetupHook) sql_fn_parser_setup: the C casts
                         * the function, whose second parameter is a
                         * SQLFunctionParseInfoPtr, to the hook's type, whose
                         * second parameter is a void *.
                         */
                        Some(core::mem::transmute::<
                            unsafe extern "C" fn(*mut ParseState, SQLFunctionParseInfoPtr),
                            unsafe extern "C" fn(*mut ParseState, *mut c_void),
                        >(sql_fn_parser_setup)),
                        pinfo as *mut c_void,
                        null_mut(),
                    );
                    querytree_list = lappend(querytree_list, querytree_sublist as *mut c_void);
                });
            }
        }

        if !haspolyarg {
            let mut rettype: Oid = InvalidOid;
            let mut rettupdesc: TupleDesc = null_mut();

            check_sql_fn_statements(querytree_list);

            let _ = get_func_result_type(funcoid, &raw mut rettype, &raw mut rettupdesc);

            let _ =
                check_sql_fn_retval(querytree_list, rettype, rettupdesc, (*proc_).prokind, false);
        }

        error_context_stack = sqlerrcontext.previous;
    }

    ReleaseSysCache(tuple);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * Error context callback for handling errors in SQL function definitions
 */
unsafe extern "C" fn sql_function_parse_error_callback(arg: *mut c_void) {
    let callback_arg: *mut parse_error_callback_arg = arg as *mut parse_error_callback_arg;

    /* See if it's a syntax error; if so, transpose to CREATE FUNCTION */
    if !function_parse_error_transpose((*callback_arg).prosrc) {
        /* If it's not a syntax error, push info onto context stack */
        errcontext!("SQL function \"%s\"", (*callback_arg).proname);
    }
}

/*
 * Adjust a syntax error occurring inside the function body of a CREATE
 * FUNCTION or DO command.  This can be used by any function validator or
 * anonymous-block handler, not only for SQL-language functions.
 * It is assumed that the syntax error position is initially relative to the
 * function body string (as passed in).  If possible, we adjust the position
 * to reference the original command text; if we can't manage that, we set
 * up an "internal query" syntax error instead.
 *
 * Returns true if a syntax error was processed, false if not.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn function_parse_error_transpose(prosrc: *const c_char) -> bool {
    let mut origerrposition: c_int;
    let newerrposition: c_int;

    /*
     * Nothing to do unless we are dealing with a syntax error that has a
     * cursor position.
     *
     * Some PLs may prefer to report the error position as an internal error
     * to begin with, so check that too.
     */
    origerrposition = geterrposition();
    if origerrposition <= 0 {
        origerrposition = getinternalerrposition();
        if origerrposition <= 0 {
            return false;
        }
    }

    /* We can get the original query text from the active portal (hack...) */
    if !ActivePortal.is_null() && (*ActivePortal).status == PORTAL_ACTIVE {
        let queryText: *const c_char = (*ActivePortal).sourceText;

        /* Try to locate the prosrc in the original text */
        newerrposition = match_prosrc_to_query(prosrc, queryText, origerrposition);
    } else {
        /*
         * Quietly give up if no ActivePortal.  This is an unusual situation
         * but it can happen in, e.g., logical replication workers.
         */
        newerrposition = -1;
    }

    if newerrposition > 0 {
        /* Successful, so fix error position to reference original query */
        errposition(newerrposition);
        /* Get rid of any report of the error as an "internal query" */
        internalerrposition(0);
        internalerrquery(null());
    } else {
        /*
         * If unsuccessful, convert the position to an internal position
         * marker and give the function text as the internal query.
         */
        errposition(0);
        internalerrposition(origerrposition);
        internalerrquery(prosrc);
    }

    true
}

/*
 * Try to locate the string literal containing the function body in the
 * given text of the CREATE FUNCTION or DO command.  If successful, return
 * the character (not byte) index within the command corresponding to the
 * given character index within the literal.  If not successful, return 0.
 */
unsafe fn match_prosrc_to_query(
    prosrc: *const c_char,
    queryText: *const c_char,
    cursorpos: c_int,
) -> c_int {
    /*
     * Rather than fully parsing the original command, we just scan the
     * command looking for $prosrc$ or 'prosrc'.  This could be fooled (though
     * not in any very probable scenarios), so fail if we find more than one
     * match.
     */
    let prosrclen: c_int = strlen(prosrc) as c_int;
    let querylen: c_int = strlen(queryText) as c_int;
    let mut matchpos: c_int = 0;
    let mut curpos: c_int;
    let mut newcursorpos: c_int = 0;

    curpos = 0;
    while curpos < querylen.wrapping_sub(prosrclen) {
        if *queryText.offset(curpos as isize) == b'$' as c_char
            && strncmp(
                prosrc,
                queryText.offset((curpos + 1) as isize),
                prosrclen as usize,
            ) == 0
            && *queryText.offset((curpos + 1 + prosrclen) as isize) == b'$' as c_char
        {
            /*
             * Found a $foo$ match.  Since there are no embedded quoting
             * characters in a dollar-quoted literal, we don't have to do any
             * fancy arithmetic; just offset by the starting position.
             */
            if matchpos != 0 {
                return 0; /* multiple matches, fail */
            }
            matchpos = pg_mbstrlen_with_len(queryText, curpos + 1).wrapping_add(cursorpos);
        } else if *queryText.offset(curpos as isize) == b'\'' as c_char
            && match_prosrc_to_literal(
                prosrc,
                queryText.offset((curpos + 1) as isize),
                cursorpos,
                &raw mut newcursorpos,
            )
        {
            /*
             * Found a 'foo' match.  match_prosrc_to_literal() has adjusted
             * for any quotes or backslashes embedded in the literal.
             */
            if matchpos != 0 {
                return 0; /* multiple matches, fail */
            }
            matchpos = pg_mbstrlen_with_len(queryText, curpos + 1).wrapping_add(newcursorpos);
        }
        curpos += 1;
    }

    matchpos
}

/*
 * Try to match the given source text to a single-quoted literal.
 * If successful, adjust newcursorpos to correspond to the character
 * (not byte) index corresponding to cursorpos in the source text.
 *
 * At entry, literal points just past a ' character.  We must check for the
 * trailing quote.
 */
unsafe fn match_prosrc_to_literal(
    mut prosrc: *const c_char,
    mut literal: *const c_char,
    mut cursorpos: c_int,
    newcursorpos: *mut c_int,
) -> bool {
    let mut newcp: c_int = cursorpos;
    let mut chlen: c_int;

    /*
     * This implementation handles backslashes and doubled quotes in the
     * string literal.  It does not handle the SQL syntax for literals
     * continued across line boundaries.
     *
     * We do the comparison a character at a time, not a byte at a time, so
     * that we can do the correct cursorpos math.
     */
    'fail: {
        while *prosrc != 0 {
            cursorpos = cursorpos.wrapping_sub(1); /* characters left before cursor */

            /*
             * Check for backslashes and doubled quotes in the literal; adjust
             * newcp when one is found before the cursor.
             */
            if *literal == b'\\' as c_char {
                literal = literal.add(1);
                if cursorpos > 0 {
                    newcp = newcp.wrapping_add(1);
                }
            } else if *literal == b'\'' as c_char {
                if *literal.add(1) != b'\'' as c_char {
                    break 'fail; /* goto fail */
                }
                literal = literal.add(1);
                if cursorpos > 0 {
                    newcp = newcp.wrapping_add(1);
                }
            }
            chlen = pg_mblen_cstr(prosrc);
            if strncmp(prosrc, literal, chlen as usize) != 0 {
                break 'fail; /* goto fail */
            }
            prosrc = prosrc.offset(chlen as isize);
            literal = literal.offset(chlen as isize);
        }

        if *literal == b'\'' as c_char && *literal.add(1) != b'\'' as c_char {
            /* success */
            *newcursorpos = newcp;
            return true;
        }
    }

    /* fail: */
    /* Must set *newcursorpos to suppress compiler warning */
    *newcursorpos = newcp;
    false
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oid_array_to_list(datum: Datum) -> *mut List {
    let array: *mut ArrayType = DatumGetArrayTypeP(datum);
    let mut values: *mut Datum = null_mut();
    let mut nelems: c_int = 0;
    let mut i: c_int;
    let mut result: *mut List = NIL;

    deconstruct_array_builtin(
        array,
        OIDOID as Oid,
        &raw mut values,
        null_mut(),
        &raw mut nelems,
    );
    i = 0;
    while i < nelems {
        result = lappend_oid(result, DatumGetObjectId(*values.add(i as usize)));
        i += 1;
    }
    result
}
