/*-------------------------------------------------------------------------
 *
 * functioncmds.rs
 *
 *	  Routines for CREATE and DROP FUNCTION commands and CREATE and DROP
 *	  CAST commands.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/functioncmds.rs
 *
 * DESCRIPTION
 *	  These routines take the parse tree and pick out the
 *	  appropriate arguments/flags, and pass the results to the
 *	  corresponding "FooCreate" routines (in src/backend/catalog) that do
 *	  the actual catalog-munging.  These routines also verify permission
 *	  of the user to execute the command.
 *
 * NOTES
 *	  These things must be defined and committed in the following order:
 *		"create function":
 *				input/output, recv/send procedures
 *		"create type":
 *				type
 *		"create operator":
 *				operators
 *
 * Ported from functioncmds.c.
 *
 * Port notes.
 *
 * The C's "keep compiler quiet" statements after an ereport(ERROR) are
 * unreachable and are left out where Rust would reject or warn about them;
 * a comment marks each place.  compute_common_attribute's forward
 * "goto procedure_error" is a labelled block that the goto breaks out of.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_short};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{strcmp, strlen};
use pg_sys::*;

pg_check_decl!(interpret_function_parameter_list(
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
pg_check_decl!(CreateFunction(_, _));
pg_check_decl!(RemoveFunctionById(_));
pg_check_decl!(AlterFunction(_, _));
pg_check_decl!(CreateCast(_));
pg_check_decl!(CreateTransform(_));
pg_check_decl!(get_transform_oid(_, _, _));
pg_check_decl!(IsThereFunctionInNamespace(_, _, _, _));
pg_check_decl!(ExecuteDoStmt(_, _, _));
pg_check_decl!(ExecuteCallStmt(_, _, _, _));
pg_check_decl!(CallStmtResultDesc(_));

/*
 *	 Examine the RETURNS clause of the CREATE FUNCTION statement
 *	 and return information about it as *prorettype_p and *returnsSet_p.
 *
 * This is more complex than the average typename lookup because we want to
 * allow a shell type to be used, or even created if the specified return type
 * doesn't exist yet.  (Without this, there's no way to define the I/O procs
 * for a new type.)  But SQL function creation won't cope, so error out if
 * the target language is SQL.  (We do this here, not in the SQL-function
 * validator, so as not to produce a NOTICE and then an ERROR for the same
 * condition.)
 */
unsafe fn compute_return_type(
    returnType: *mut TypeName,
    languageOid: Oid,
    prorettype_p: *mut Oid,
    returnsSet_p: *mut bool,
) {
    pg_func!(compute_return_type);
    let rettype: Oid;
    let typtup: Type;
    let mut aclresult: AclResult;
    let attempt_shell_creation: bool;

    /*
     * If this looks like it could be an input function, and the type doesn't
     * exist, we'll create it as a shell type.
     *
     * If the type name contains any modifiers like %TYPE, type[] array
     * syntax, or typmod decoration, it's not an input function, or at least
     * not one for which we'd want to automatically create a shell type.
     *
     * Only C-coded functions can be I/O functions.  We enforce this
     * restriction here mainly to prevent littering the catalogs with shell
     * types due to simple typos in user-defined function definitions.
     */
    attempt_shell_creation = !(*returnType).pct_type
        && (*returnType).arrayBounds.is_null()
        && (*returnType).typmods == NIL
        && (languageOid == INTERNALlanguageId as Oid || languageOid == ClanguageId as Oid);

    typtup = LookupTypeName(null_mut(), returnType, null_mut(), false);
    if !typtup.is_null() {
        /*
         * Found an existing type with the given name.  Check if it's a shell
         * type.
         */
        if !(*(GETSTRUCT(typtup) as Form_pg_type)).typisdefined {
            if languageOid == SQLlanguageId as Oid {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                    errmsg!(
                        "SQL function cannot return shell type %s",
                        TypeNameToString(returnType)
                    )
                );
            } else {
                ereport!(
                    NOTICE,
                    errcode(ERRCODE_WRONG_OBJECT_TYPE),
                    errmsg!(
                        "return type %s is only a shell",
                        TypeNameToString(returnType)
                    )
                );
            }
        }
        rettype = typeTypeId(typtup);
        ReleaseSysCache(typtup);
    } else if !attempt_shell_creation {
        /* Type not found and we don't want to create a shell type */
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("type \"%s\" does not exist", TypeNameToString(returnType))
        );
    } else {
        /* Make a shell type */
        let namespaceId: Oid;
        let mut typname: *mut c_char = null_mut();
        let address: ObjectAddress;

        ereport!(
            NOTICE,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "type \"%s\" is not yet defined",
                TypeNameToString(returnType)
            ),
            errdetail!("Creating a shell type definition.")
        );

        namespaceId = QualifiedNameGetCreationNamespace((*returnType).names, &raw mut typname);
        aclresult = object_aclcheck(
            NamespaceRelationId as Oid,
            namespaceId,
            GetUserId(),
            ACL_CREATE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error(aclresult, OBJECT_SCHEMA, get_namespace_name(namespaceId));
        }

        address = TypeShellMake(typname, namespaceId, GetUserId());
        rettype = address.objectId;
        Assert!(OidIsValid(rettype));
        /* Ensure the new shell type is visible to ProcedureCreate */
        CommandCounterIncrement();
    }

    aclresult = object_aclcheck(
        TypeRelationId as Oid,
        rettype,
        GetUserId(),
        ACL_USAGE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error_type(aclresult, rettype);
    }

    *prorettype_p = rettype;
    *returnsSet_p = (*returnType).setof;
}

/*
 * Interpret the function parameter list of a CREATE FUNCTION,
 * CREATE PROCEDURE, or CREATE AGGREGATE statement.
 *
 * Input parameters:
 * parameters: list of FunctionParameter structs
 * languageOid: OID of function language (InvalidOid if it's CREATE AGGREGATE)
 * objtype: identifies type of object being created
 *
 * Results are stored into output parameters.  parameterTypes must always
 * be created, but the other arrays/lists can be NULL pointers if not needed.
 * variadicArgType is set to the variadic array type if there's a VARIADIC
 * parameter (there can be only one); or to InvalidOid if not.
 * requiredResultType is set to InvalidOid if there are no OUT parameters,
 * else it is set to the OID of the implied result type.
 */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)] /* the C's signature */
pub unsafe extern "C" fn interpret_function_parameter_list(
    pstate: *mut ParseState,
    parameters: *mut List,
    languageOid: Oid,
    objtype: ObjectType,
    parameterTypes: *mut *mut oidvector,
    parameterTypes_list: *mut *mut List,
    allParameterTypes: *mut *mut ArrayType,
    parameterModes: *mut *mut ArrayType,
    parameterNames: *mut *mut ArrayType,
    inParameterNames_list: *mut *mut List,
    parameterDefaults: *mut *mut List,
    variadicArgType: *mut Oid,
    requiredResultType: *mut Oid,
) {
    pg_func!(interpret_function_parameter_list);
    let parameterCount: c_int = list_length(parameters);
    let inTypes: *mut Oid;
    let mut inCount: c_int = 0;
    let allTypes: *mut Datum;
    let paramModes: *mut Datum;
    let paramNames: *mut Datum;
    let mut outCount: c_int = 0;
    let mut varCount: c_int = 0;
    let mut have_names: bool = false;
    let mut have_defaults: bool = false;
    let mut x: *mut ListCell;
    let mut i: c_int;

    *variadicArgType = InvalidOid; /* default result */
    *requiredResultType = InvalidOid; /* default result */

    inTypes = palloc((parameterCount as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
    allTypes = palloc((parameterCount as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
    paramModes = palloc((parameterCount as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
    paramNames = palloc0((parameterCount as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
    *parameterDefaults = NIL;

    /* Scan the list and extract data into work arrays */
    i = 0;
    foreach!(x, parameters, {
        let fp: *mut FunctionParameter = *lfirst(x) as *mut FunctionParameter;
        let t: *mut TypeName = (*fp).argType;
        let mut fpmode: FunctionParameterMode = (*fp).mode;
        let mut isinput: bool = false;
        let toid: Oid;
        let typtup: Type;
        let aclresult: AclResult;

        /* For our purposes here, a defaulted mode spec is identical to IN */
        if fpmode == FUNC_PARAM_DEFAULT {
            fpmode = FUNC_PARAM_IN;
        }

        typtup = LookupTypeName(pstate, t, null_mut(), false);
        if !typtup.is_null() {
            if !(*(GETSTRUCT(typtup) as Form_pg_type)).typisdefined {
                /* As above, hard error if language is SQL */
                if languageOid == SQLlanguageId as Oid {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                        errmsg!(
                            "SQL function cannot accept shell type %s",
                            TypeNameToString(t)
                        ),
                        parser_errposition(pstate, (*t).location)
                    );
                }
                /* We don't allow creating aggregates on shell types either */
                else if objtype == OBJECT_AGGREGATE {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                        errmsg!("aggregate cannot accept shell type %s", TypeNameToString(t)),
                        parser_errposition(pstate, (*t).location)
                    );
                } else {
                    ereport!(
                        NOTICE,
                        errcode(ERRCODE_WRONG_OBJECT_TYPE),
                        errmsg!("argument type %s is only a shell", TypeNameToString(t)),
                        parser_errposition(pstate, (*t).location)
                    );
                }
            }
            toid = typeTypeId(typtup);
            ReleaseSysCache(typtup);
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("type %s does not exist", TypeNameToString(t)),
                parser_errposition(pstate, (*t).location)
            );
            /* toid = InvalidOid; keep compiler quiet: unreachable */
        }

        aclresult = object_aclcheck(
            TypeRelationId as Oid,
            toid,
            GetUserId(),
            ACL_USAGE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error_type(aclresult, toid);
        }

        if (*t).setof {
            if objtype == OBJECT_AGGREGATE {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                    errmsg!("aggregates cannot accept set arguments"),
                    parser_errposition(pstate, (*fp).location)
                );
            } else if objtype == OBJECT_PROCEDURE {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                    errmsg!("procedures cannot accept set arguments"),
                    parser_errposition(pstate, (*fp).location)
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                    errmsg!("functions cannot accept set arguments"),
                    parser_errposition(pstate, (*fp).location)
                );
            }
        }

        /* handle input parameters */
        if fpmode != FUNC_PARAM_OUT && fpmode != FUNC_PARAM_TABLE {
            /* other input parameters can't follow a VARIADIC parameter */
            if varCount > 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                    errmsg!("VARIADIC parameter must be the last input parameter"),
                    parser_errposition(pstate, (*fp).location)
                );
            }
            /* inCount < parameterCount: one per list element */
            *inTypes.add(inCount as usize) = toid;
            inCount += 1;
            isinput = true;
            if !parameterTypes_list.is_null() {
                *parameterTypes_list = lappend_oid(*parameterTypes_list, toid);
            }
            if !inParameterNames_list.is_null() {
                *inParameterNames_list = lappend(
                    *inParameterNames_list,
                    makeString(if !(*fp).name.is_null() {
                        (*fp).name
                    } else {
                        pstrdup(c"".as_ptr())
                    }) as *mut _,
                );
            }
        }

        /* handle output parameters */
        if fpmode != FUNC_PARAM_IN && fpmode != FUNC_PARAM_VARIADIC {
            if objtype == OBJECT_PROCEDURE {
                /*
                 * We disallow OUT-after-VARIADIC only for procedures.  While
                 * such a case causes no confusion in ordinary function calls,
                 * it would cause confusion in a CALL statement.
                 */
                if varCount > 0 {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                        errmsg!("VARIADIC parameter must be the last parameter"),
                        parser_errposition(pstate, (*fp).location)
                    );
                }
                /* Procedures with output parameters always return RECORD */
                *requiredResultType = RECORDOID as Oid;
            } else if outCount == 0 {
                /* save first output param's type */
                *requiredResultType = toid;
            }
            /* bounded by the list length */
            outCount += 1;
        }

        if fpmode == FUNC_PARAM_VARIADIC {
            *variadicArgType = toid;
            /* bounded by the list length */
            varCount += 1;
            /* validate variadic parameter type */
            match toid {
                t if t == ANYARRAYOID as Oid
                    || t == ANYCOMPATIBLEARRAYOID as Oid
                    || t == ANYOID as Oid =>
                { /* okay */ }
                _ => {
                    if !OidIsValid(get_element_type(toid)) {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                            errmsg!("VARIADIC parameter must be an array"),
                            parser_errposition(pstate, (*fp).location)
                        );
                    }
                }
            }
        }

        *allTypes.add(i as usize) = ObjectIdGetDatum(toid);

        *paramModes.add(i as usize) = CharGetDatum(fpmode as c_char);

        if !(*fp).name.is_null() && *(*fp).name != 0 {
            let mut px: *mut ListCell;

            /*
             * As of Postgres 9.0 we disallow using the same name for two
             * input or two output function parameters.  Depending on the
             * function's language, conflicting input and output names might
             * be bad too, but we leave it to the PL to complain if so.
             */
            foreach!(px, parameters, {
                let prevfp: *mut FunctionParameter = *lfirst(px) as *mut FunctionParameter;
                let mut prevfpmode: FunctionParameterMode;

                if prevfp == fp {
                    break;
                }
                /* as above, default mode is IN */
                prevfpmode = (*prevfp).mode;
                if prevfpmode == FUNC_PARAM_DEFAULT {
                    prevfpmode = FUNC_PARAM_IN;
                }
                /* pure in doesn't conflict with pure out */
                if (fpmode == FUNC_PARAM_IN || fpmode == FUNC_PARAM_VARIADIC)
                    && (prevfpmode == FUNC_PARAM_OUT || prevfpmode == FUNC_PARAM_TABLE)
                {
                    continue;
                }
                if (prevfpmode == FUNC_PARAM_IN || prevfpmode == FUNC_PARAM_VARIADIC)
                    && (fpmode == FUNC_PARAM_OUT || fpmode == FUNC_PARAM_TABLE)
                {
                    continue;
                }
                if !(*prevfp).name.is_null()
                    && *(*prevfp).name != 0
                    && strcmp((*prevfp).name, (*fp).name) == 0
                {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                        errmsg!("parameter name \"%s\" used more than once", (*fp).name),
                        parser_errposition(pstate, (*fp).location)
                    );
                }
            });

            *paramNames.add(i as usize) = CStringGetTextDatum((*fp).name);
            have_names = true;
        }

        if !(*fp).defexpr.is_null() {
            let mut def: *mut Node;

            if !isinput {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                    errmsg!("only input parameters can have default values"),
                    parser_errposition(pstate, (*fp).location)
                );
            }

            def = transformExpr(pstate, (*fp).defexpr, EXPR_KIND_FUNCTION_DEFAULT);
            def = coerce_to_specific_type(pstate, def, toid, c"DEFAULT".as_ptr());
            assign_expr_collations(pstate, def);

            /*
             * Make sure no variables are referred to (this is probably dead
             * code now that add_missing_from is history).
             */
            if (*pstate).p_rtable != NIL || contain_var_clause(def) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
                    errmsg!("cannot use table references in parameter default value"),
                    parser_errposition(pstate, (*fp).location)
                );
            }

            /*
             * transformExpr() should have already rejected subqueries,
             * aggregates, and window functions, based on the EXPR_KIND_ for a
             * default expression.
             *
             * It can't return a set either --- but coerce_to_specific_type
             * already checked that for us.
             *
             * Note: the point of these restrictions is to ensure that an
             * expression that, on its face, hasn't got subplans, aggregates,
             * etc cannot suddenly have them after function default arguments
             * are inserted.
             */

            *parameterDefaults = lappend(*parameterDefaults, def as *mut _);
            have_defaults = true;
        } else {
            if isinput && have_defaults {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                    errmsg!(
                        "input parameters after one with a default value must also have defaults"
                    ),
                    parser_errposition(pstate, (*fp).location)
                );
            }

            /*
             * For procedures, we also can't allow OUT parameters after one
             * with a default, because the same sort of confusion arises in a
             * CALL statement.
             */
            if objtype == OBJECT_PROCEDURE && have_defaults {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                    errmsg!(
                        "procedure OUT parameters cannot appear after one with a default value"
                    ),
                    parser_errposition(pstate, (*fp).location)
                );
            }
        }

        i += 1;
    });

    /* Now construct the proper outputs as needed */
    *parameterTypes = buildoidvector(inTypes, inCount);

    if outCount > 0 || varCount > 0 {
        *allParameterTypes = construct_array_builtin(allTypes, parameterCount, OIDOID as Oid);
        *parameterModes = construct_array_builtin(paramModes, parameterCount, CHAROID as Oid);
        if outCount > 1 {
            *requiredResultType = RECORDOID as Oid;
        }
        /* otherwise we set requiredResultType correctly above */
    } else {
        *allParameterTypes = null_mut();
        *parameterModes = null_mut();
    }

    if have_names {
        i = 0;
        while i < parameterCount {
            if *paramNames.add(i as usize) == PointerGetDatum(null_mut::<c_char>()) {
                *paramNames.add(i as usize) = CStringGetTextDatum(c"".as_ptr());
            }
            i += 1;
        }
        *parameterNames = construct_array_builtin(paramNames, parameterCount, TEXTOID as Oid);
    } else {
        *parameterNames = null_mut();
    }
}

/*
 * Recognize one of the options that can be passed to both CREATE
 * FUNCTION and ALTER FUNCTION and return it via one of the out
 * parameters. Returns true if the passed option was recognized. If
 * the out parameter we were going to assign to points to non-NULL,
 * raise a duplicate-clause error.  (We don't try to detect duplicate
 * SET parameters though --- if you're redundant, the last one wins.)
 */
#[allow(clippy::too_many_arguments)] /* the C's signature */
unsafe fn compute_common_attribute(
    pstate: *mut ParseState,
    is_procedure: bool,
    defel: *mut DefElem,
    volatility_item: *mut *mut DefElem,
    strict_item: *mut *mut DefElem,
    security_item: *mut *mut DefElem,
    leakproof_item: *mut *mut DefElem,
    set_items: *mut *mut List,
    cost_item: *mut *mut DefElem,
    rows_item: *mut *mut DefElem,
    support_item: *mut *mut DefElem,
    parallel_item: *mut *mut DefElem,
) -> bool {
    pg_func!(compute_common_attribute);

    /* each "goto procedure_error" of the C is "break 'procedure_error" */
    'procedure_error: {
        if strcmp((*defel).defname, c"volatility".as_ptr()) == 0 {
            if is_procedure {
                break 'procedure_error;
            }
            if !(*volatility_item).is_null() {
                errorConflictingDefElem(defel, pstate);
            }

            *volatility_item = defel;
        } else if strcmp((*defel).defname, c"strict".as_ptr()) == 0 {
            if is_procedure {
                break 'procedure_error;
            }
            if !(*strict_item).is_null() {
                errorConflictingDefElem(defel, pstate);
            }

            *strict_item = defel;
        } else if strcmp((*defel).defname, c"security".as_ptr()) == 0 {
            if !(*security_item).is_null() {
                errorConflictingDefElem(defel, pstate);
            }

            *security_item = defel;
        } else if strcmp((*defel).defname, c"leakproof".as_ptr()) == 0 {
            if is_procedure {
                break 'procedure_error;
            }
            if !(*leakproof_item).is_null() {
                errorConflictingDefElem(defel, pstate);
            }

            *leakproof_item = defel;
        } else if strcmp((*defel).defname, c"set".as_ptr()) == 0 {
            *set_items = lappend(*set_items, (*defel).arg as *mut _);
        } else if strcmp((*defel).defname, c"cost".as_ptr()) == 0 {
            if is_procedure {
                break 'procedure_error;
            }
            if !(*cost_item).is_null() {
                errorConflictingDefElem(defel, pstate);
            }

            *cost_item = defel;
        } else if strcmp((*defel).defname, c"rows".as_ptr()) == 0 {
            if is_procedure {
                break 'procedure_error;
            }
            if !(*rows_item).is_null() {
                errorConflictingDefElem(defel, pstate);
            }

            *rows_item = defel;
        } else if strcmp((*defel).defname, c"support".as_ptr()) == 0 {
            if is_procedure {
                break 'procedure_error;
            }
            if !(*support_item).is_null() {
                errorConflictingDefElem(defel, pstate);
            }

            *support_item = defel;
        } else if strcmp((*defel).defname, c"parallel".as_ptr()) == 0 {
            if is_procedure {
                break 'procedure_error;
            }
            if !(*parallel_item).is_null() {
                errorConflictingDefElem(defel, pstate);
            }

            *parallel_item = defel;
        } else {
            return false;
        }

        /* Recognized an option */
        return true;
    }

    /* procedure_error: */
    ereport!(
        ERROR,
        errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
        errmsg!("invalid attribute in procedure definition"),
        parser_errposition(pstate, (*defel).location)
    );
    /* return false; unreachable */
}

unsafe fn interpret_func_volatility(defel: *mut DefElem) -> c_char {
    pg_func!(interpret_func_volatility);
    let str: *mut c_char = strVal((*defel).arg);

    if strcmp(str, c"immutable".as_ptr()) == 0 {
        return PROVOLATILE_IMMUTABLE as c_char;
    } else if strcmp(str, c"stable".as_ptr()) == 0 {
        return PROVOLATILE_STABLE as c_char;
    } else if strcmp(str, c"volatile".as_ptr()) == 0 {
        return PROVOLATILE_VOLATILE as c_char;
    } else {
        elog!(ERROR, "invalid volatility \"%s\"", str);
        /* return 0; keep compiler quiet: unreachable */
    }
}

unsafe fn interpret_func_parallel(defel: *mut DefElem) -> c_char {
    pg_func!(interpret_func_parallel);
    let str: *mut c_char = strVal((*defel).arg);

    if strcmp(str, c"safe".as_ptr()) == 0 {
        return PROPARALLEL_SAFE as c_char;
    } else if strcmp(str, c"unsafe".as_ptr()) == 0 {
        return PROPARALLEL_UNSAFE as c_char;
    } else if strcmp(str, c"restricted".as_ptr()) == 0 {
        return PROPARALLEL_RESTRICTED as c_char;
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("parameter \"parallel\" must be SAFE, RESTRICTED, or UNSAFE")
        );
        /* return PROPARALLEL_UNSAFE; keep compiler quiet: unreachable */
    }
}

/*
 * Update a proconfig value according to a list of VariableSetStmt items.
 *
 * The input and result may be NULL to signify a null entry.
 */
unsafe fn update_proconfig_value(mut a: *mut ArrayType, set_items: *mut List) -> *mut ArrayType {
    let mut l: *mut ListCell;

    foreach!(l, set_items, {
        let sstmt: *mut VariableSetStmt = lfirst_node(T_VariableSetStmt, l);

        if (*sstmt).kind == VAR_RESET_ALL {
            a = null_mut();
        } else {
            let valuestr: *mut c_char = ExtractSetVariableArgs(sstmt);

            if !valuestr.is_null() {
                a = GUCArrayAdd(a, (*sstmt).name, valuestr);
            } else {
                /* RESET */
                a = GUCArrayDelete(a, (*sstmt).name);
            }
        }
    });

    return a;
}

unsafe fn interpret_func_support(defel: *mut DefElem) -> Oid {
    pg_func!(interpret_func_support);
    let procName: *mut List = defGetQualifiedName(defel);
    let procOid: Oid;
    /* uninitialized in the C */
    let mut argList: [Oid; 1] = [0; 1];

    /*
     * Support functions always take one INTERNAL argument and return
     * INTERNAL.
     */
    argList[0] = INTERNALOID as Oid;

    procOid = LookupFuncName(procName, 1, argList.as_ptr(), true);
    if !OidIsValid(procOid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!(
                "function %s does not exist",
                func_signature_string(procName, 1, NIL, argList.as_ptr())
            )
        );
    }

    if get_func_rettype(procOid) != INTERNALOID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "support function %s must return type %s",
                NameListToString(procName),
                c"internal".as_ptr()
            )
        );
    }

    /*
     * Someday we might want an ACL check here; but for now, we insist that
     * you be superuser to specify a support function, so privilege on the
     * support function is moot.
     */
    if !superuser() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("must be superuser to specify a support function")
        );
    }

    return procOid;
}

/*
 * Dissect the list of options assembled in gram.y into function
 * attributes.
 */
#[allow(clippy::too_many_arguments)] /* the C's signature */
unsafe fn compute_function_attributes(
    pstate: *mut ParseState,
    is_procedure: bool,
    options: *mut List,
    as_: *mut *mut List,
    language: *mut *mut c_char,
    transform: *mut *mut Node,
    windowfunc_p: *mut bool,
    volatility_p: *mut c_char,
    strict_p: *mut bool,
    security_definer: *mut bool,
    leakproof_p: *mut bool,
    proconfig: *mut *mut ArrayType,
    procost: *mut float4,
    prorows: *mut float4,
    prosupport: *mut Oid,
    parallel_p: *mut c_char,
) {
    pg_func!(compute_function_attributes);
    let mut option: *mut ListCell;
    let mut as_item: *mut DefElem = null_mut();
    let mut language_item: *mut DefElem = null_mut();
    let mut transform_item: *mut DefElem = null_mut();
    let mut windowfunc_item: *mut DefElem = null_mut();
    let mut volatility_item: *mut DefElem = null_mut();
    let mut strict_item: *mut DefElem = null_mut();
    let mut security_item: *mut DefElem = null_mut();
    let mut leakproof_item: *mut DefElem = null_mut();
    let mut set_items: *mut List = NIL;
    let mut cost_item: *mut DefElem = null_mut();
    let mut rows_item: *mut DefElem = null_mut();
    let mut support_item: *mut DefElem = null_mut();
    let mut parallel_item: *mut DefElem = null_mut();

    foreach!(option, options, {
        let defel: *mut DefElem = *lfirst(option) as *mut DefElem;

        if strcmp((*defel).defname, c"as".as_ptr()) == 0 {
            if !as_item.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            as_item = defel;
        } else if strcmp((*defel).defname, c"language".as_ptr()) == 0 {
            if !language_item.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            language_item = defel;
        } else if strcmp((*defel).defname, c"transform".as_ptr()) == 0 {
            if !transform_item.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            transform_item = defel;
        } else if strcmp((*defel).defname, c"window".as_ptr()) == 0 {
            if !windowfunc_item.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            if is_procedure {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                    errmsg!("invalid attribute in procedure definition"),
                    parser_errposition(pstate, (*defel).location)
                );
            }
            windowfunc_item = defel;
        } else if compute_common_attribute(
            pstate,
            is_procedure,
            defel,
            &raw mut volatility_item,
            &raw mut strict_item,
            &raw mut security_item,
            &raw mut leakproof_item,
            &raw mut set_items,
            &raw mut cost_item,
            &raw mut rows_item,
            &raw mut support_item,
            &raw mut parallel_item,
        ) {
            /* recognized common option */
            continue;
        } else {
            elog!(ERROR, "option \"%s\" not recognized", (*defel).defname);
        }
    });

    if !as_item.is_null() {
        *as_ = (*as_item).arg as *mut List;
    }
    if !language_item.is_null() {
        *language = strVal((*language_item).arg);
    }
    if !transform_item.is_null() {
        *transform = (*transform_item).arg;
    }
    if !windowfunc_item.is_null() {
        *windowfunc_p = boolVal((*windowfunc_item).arg);
    }
    if !volatility_item.is_null() {
        *volatility_p = interpret_func_volatility(volatility_item);
    }
    if !strict_item.is_null() {
        *strict_p = boolVal((*strict_item).arg);
    }
    if !security_item.is_null() {
        *security_definer = boolVal((*security_item).arg);
    }
    if !leakproof_item.is_null() {
        *leakproof_p = boolVal((*leakproof_item).arg);
    }
    if !set_items.is_null() {
        *proconfig = update_proconfig_value(null_mut(), set_items);
    }
    if !cost_item.is_null() {
        *procost = defGetNumeric(cost_item) as float4;
        if *procost <= 0.0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("COST must be positive")
            );
        }
    }
    if !rows_item.is_null() {
        *prorows = defGetNumeric(rows_item) as float4;
        if *prorows <= 0.0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("ROWS must be positive")
            );
        }
    }
    if !support_item.is_null() {
        *prosupport = interpret_func_support(support_item);
    }
    if !parallel_item.is_null() {
        *parallel_p = interpret_func_parallel(parallel_item);
    }
}

/*
 * For a dynamically linked C language object, the form of the clause is
 *
 *	   AS <object file name> [, <link symbol name> ]
 *
 * In all other cases
 *
 *	   AS <object reference, or sql code>
 */
#[allow(clippy::too_many_arguments)] /* the C's signature */
unsafe fn interpret_AS_clause(
    languageOid: Oid,
    languageName: *const c_char,
    funcname: *mut c_char,
    as_: *mut List,
    sql_body_in: *mut Node,
    parameterTypes: *mut List,
    inParameterNames: *mut List,
    prosrc_str_p: *mut *mut c_char,
    probin_str_p: *mut *mut c_char,
    sql_body_out: *mut *mut Node,
    queryString: *const c_char,
) {
    pg_func!(interpret_AS_clause);
    if sql_body_in.is_null() && as_.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
            errmsg!("no function body specified")
        );
    }

    if !sql_body_in.is_null() && !as_.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
            errmsg!("duplicate function body specified")
        );
    }

    if !sql_body_in.is_null() && languageOid != SQLlanguageId as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
            errmsg!("inline SQL function body only valid for language SQL")
        );
    }

    *sql_body_out = null_mut();

    if languageOid == ClanguageId as Oid {
        /*
         * For "C" language, store the file name in probin and, when given,
         * the link symbol name in prosrc.  If link symbol is omitted,
         * substitute procedure name.  We also allow link symbol to be
         * specified as "-", since that was the habit in PG versions before
         * 8.4, and there might be dump files out there that don't translate
         * that back to "omitted".
         */
        *probin_str_p = strVal(*linitial(as_));
        if list_length(as_) == 1 {
            *prosrc_str_p = funcname;
        } else {
            *prosrc_str_p = strVal(*lsecond(as_));
            if strcmp(*prosrc_str_p, c"-".as_ptr()) == 0 {
                *prosrc_str_p = funcname;
            }
        }
    } else if !sql_body_in.is_null() {
        let pinfo: SQLFunctionParseInfoPtr;

        pinfo = palloc0_object::<SQLFunctionParseInfo>();

        (*pinfo).fname = funcname;
        (*pinfo).nargs = list_length(parameterTypes);
        Assert!((*pinfo).nargs == list_length(inParameterNames));
        (*pinfo).argtypes =
            palloc(((*pinfo).nargs as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
        (*pinfo).argnames = palloc(((*pinfo).nargs as Size).wrapping_mul(size_of::<*mut c_char>()))
            as *mut *mut c_char;
        let mut i: c_int = 0;
        while i < (*pinfo).nargs {
            let s: *mut c_char = strVal(list_nth(inParameterNames, i));

            *(*pinfo).argtypes.add(i as usize) = list_nth_oid(parameterTypes, i);
            if IsPolymorphicType(*(*pinfo).argtypes.add(i as usize)) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                    errmsg!(
                        "SQL function with unquoted function body cannot have polymorphic arguments"
                    )
                );
            }

            if *s != 0 {
                *(*pinfo).argnames.add(i as usize) = s;
            } else {
                *(*pinfo).argnames.add(i as usize) = null_mut();
            }
            i += 1;
        }

        if IsA(sql_body_in, T_List) {
            let stmts: *mut List =
                linitial_node(T_List, castNode::<List, Node>(T_List, sql_body_in));
            let mut lc: *mut ListCell;
            let mut transformed_stmts: *mut List = NIL;

            foreach!(lc, stmts, {
                let stmt: *mut Node = *lfirst(lc) as *mut Node;
                let q: *mut Query;
                let pstate: *mut ParseState = make_parsestate(null_mut());

                (*pstate).p_sourcetext = queryString;
                sql_fn_parser_setup(pstate, pinfo);
                q = transformStmt(pstate, stmt);
                if (*q).commandType == CMD_UTILITY {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "%s is not yet supported in unquoted SQL function body",
                            GetCommandTagName(CreateCommandTag((*q).utilityStmt))
                        )
                    );
                }
                transformed_stmts = lappend(transformed_stmts, q as *mut _);
                free_parsestate(pstate);
            });

            *sql_body_out = list_make1(transformed_stmts) as *mut Node;
        } else {
            let q: *mut Query;
            let pstate: *mut ParseState = make_parsestate(null_mut());

            (*pstate).p_sourcetext = queryString;
            sql_fn_parser_setup(pstate, pinfo);
            q = transformStmt(pstate, sql_body_in);
            if (*q).commandType == CMD_UTILITY {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "%s is not yet supported in unquoted SQL function body",
                        GetCommandTagName(CreateCommandTag((*q).utilityStmt))
                    )
                );
            }
            free_parsestate(pstate);

            *sql_body_out = q as *mut Node;
        }

        /*
         * We must put something in prosrc.  For the moment, just record an
         * empty string.  It might be useful to store the original text of the
         * CREATE FUNCTION statement --- but to make actual use of that in
         * error reports, we'd also have to adjust readfuncs.c to not throw
         * away node location fields when reading prosqlbody.
         */
        *prosrc_str_p = pstrdup(c"".as_ptr());

        /* But we definitely don't need probin. */
        *probin_str_p = null_mut();
    } else {
        /* Everything else wants the given string in prosrc. */
        *prosrc_str_p = strVal(*linitial(as_));
        *probin_str_p = null_mut();

        if list_length(as_) != 1 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!("only one AS item needed for language \"%s\"", languageName)
            );
        }

        if languageOid == INTERNALlanguageId as Oid {
            /*
             * In PostgreSQL versions before 6.5, the SQL name of the created
             * function could not be different from the internal name, and
             * "prosrc" wasn't used.  So there is code out there that does
             * CREATE FUNCTION xyz AS '' LANGUAGE internal. To preserve some
             * modicum of backwards compatibility, accept an empty "prosrc"
             * value as meaning the supplied SQL function name.
             */
            if strlen(*prosrc_str_p) == 0 {
                *prosrc_str_p = funcname;
            }
        }
    }
}

/*
 * CreateFunction
 *	 Execute a CREATE FUNCTION (or CREATE PROCEDURE) utility statement.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateFunction(
    pstate: *mut ParseState,
    stmt: *mut CreateFunctionStmt,
) -> ObjectAddress {
    pg_func!(CreateFunction);
    let mut probin_str: *mut c_char = null_mut();
    let mut prosrc_str: *mut c_char = null_mut();
    let mut prosqlbody: *mut Node = null_mut();
    let mut prorettype: Oid = InvalidOid;
    let mut returnsSet: bool = false;
    let mut language: *mut c_char;
    let languageOid: Oid;
    let languageValidator: Oid;
    let mut transformDefElem: *mut Node = null_mut();
    let mut funcname: *mut c_char = null_mut();
    let namespaceId: Oid;
    let mut aclresult: AclResult;
    let mut parameterTypes: *mut oidvector = null_mut();
    let mut parameterTypes_list: *mut List = NIL;
    let mut allParameterTypes: *mut ArrayType = null_mut();
    let mut parameterModes: *mut ArrayType = null_mut();
    let mut parameterNames: *mut ArrayType = null_mut();
    let mut inParameterNames_list: *mut List = NIL;
    let mut parameterDefaults: *mut List = NIL;
    let mut variadicArgType: Oid = InvalidOid;
    let mut trftypes_list: *mut List = NIL;
    let mut trfoids_list: *mut List = NIL;
    let trftypes: *mut ArrayType;
    let mut requiredResultType: Oid = InvalidOid;
    let mut isWindowFunc: bool;
    let mut isStrict: bool;
    let mut security: bool;
    let mut isLeakProof: bool;
    let mut volatility: c_char;
    let mut proconfig: *mut ArrayType;
    let mut procost: float4;
    let mut prorows: float4;
    let mut prosupport: Oid;
    let languageTuple: HeapTuple;
    let languageStruct: Form_pg_language;
    let mut as_clause: *mut List;
    let mut parallel: c_char;

    /* Convert list of names to a name and namespace */
    namespaceId = QualifiedNameGetCreationNamespace((*stmt).funcname, &raw mut funcname);

    /* Check we have creation rights in target namespace */
    aclresult = object_aclcheck(
        NamespaceRelationId as Oid,
        namespaceId,
        GetUserId(),
        ACL_CREATE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_SCHEMA, get_namespace_name(namespaceId));
    }

    /* Set default attributes */
    as_clause = NIL;
    language = null_mut();
    isWindowFunc = false;
    isStrict = false;
    security = false;
    isLeakProof = false;
    volatility = PROVOLATILE_VOLATILE as c_char;
    proconfig = null_mut();
    procost = -1.0; /* indicates not set */
    prorows = -1.0; /* indicates not set */
    prosupport = InvalidOid;
    parallel = PROPARALLEL_UNSAFE as c_char;

    /* Extract non-default attributes from stmt->options list */
    compute_function_attributes(
        pstate,
        (*stmt).is_procedure,
        (*stmt).options,
        &raw mut as_clause,
        &raw mut language,
        &raw mut transformDefElem,
        &raw mut isWindowFunc,
        &raw mut volatility,
        &raw mut isStrict,
        &raw mut security,
        &raw mut isLeakProof,
        &raw mut proconfig,
        &raw mut procost,
        &raw mut prorows,
        &raw mut prosupport,
        &raw mut parallel,
    );

    if language.is_null() {
        if !(*stmt).sql_body.is_null() {
            language = c"sql".as_ptr() as *mut c_char;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!("no language specified")
            );
        }
    }

    /* Look up the language and validate permissions */
    languageTuple = SearchSysCache1(LANGNAME, PointerGetDatum(language));
    if !HeapTupleIsValid(languageTuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("language \"%s\" does not exist", language),
            if extension_file_exists(language) {
                errhint!("Use CREATE EXTENSION to load the language into the database.")
            } else {
                0
            }
        );
    }

    languageStruct = GETSTRUCT(languageTuple) as Form_pg_language;
    languageOid = (*languageStruct).oid;

    if (*languageStruct).lanpltrusted {
        /* if trusted language, need USAGE privilege */
        aclresult = object_aclcheck(
            LanguageRelationId as Oid,
            languageOid,
            GetUserId(),
            ACL_USAGE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error(
                aclresult,
                OBJECT_LANGUAGE,
                NameStr(&raw const (*languageStruct).lanname),
            );
        }
    } else {
        /* if untrusted language, must be superuser */
        if !superuser() {
            aclcheck_error(
                ACLCHECK_NO_PRIV,
                OBJECT_LANGUAGE,
                NameStr(&raw const (*languageStruct).lanname),
            );
        }
    }

    languageValidator = (*languageStruct).lanvalidator;

    ReleaseSysCache(languageTuple);

    /*
     * Only superuser is allowed to create leakproof functions because
     * leakproof functions can see tuples which have not yet been filtered out
     * by security barrier views or row-level security policies.
     */
    if isLeakProof && !superuser() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("only superuser can define a leakproof function")
        );
    }

    if !transformDefElem.is_null() {
        let mut lc: *mut ListCell;

        foreach!(lc, castNode::<List, Node>(T_List, transformDefElem), {
            let mut typeid: Oid = typenameTypeId(null_mut(), lfirst_node(T_TypeName, lc));
            let elt: Oid = get_base_element_type(typeid);
            let transformid: Oid;

            typeid = if elt != 0 { elt } else { typeid };
            transformid = get_transform_oid(typeid, languageOid, false);
            trftypes_list = lappend_oid(trftypes_list, typeid);
            trfoids_list = lappend_oid(trfoids_list, transformid);
        });
    }

    /*
     * Convert remaining parameters of CREATE to form wanted by
     * ProcedureCreate.
     */
    interpret_function_parameter_list(
        pstate,
        (*stmt).parameters,
        languageOid,
        if (*stmt).is_procedure {
            OBJECT_PROCEDURE
        } else {
            OBJECT_FUNCTION
        },
        &raw mut parameterTypes,
        &raw mut parameterTypes_list,
        &raw mut allParameterTypes,
        &raw mut parameterModes,
        &raw mut parameterNames,
        &raw mut inParameterNames_list,
        &raw mut parameterDefaults,
        &raw mut variadicArgType,
        &raw mut requiredResultType,
    );

    if (*stmt).is_procedure {
        Assert!((*stmt).returnType.is_null());
        prorettype = if requiredResultType != 0 {
            requiredResultType
        } else {
            VOIDOID as Oid
        };
        returnsSet = false;
    } else if !(*stmt).returnType.is_null() {
        /* explicit RETURNS clause */
        compute_return_type(
            (*stmt).returnType,
            languageOid,
            &raw mut prorettype,
            &raw mut returnsSet,
        );
        if OidIsValid(requiredResultType) && prorettype != requiredResultType {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!(
                    "function result type must be %s because of OUT parameters",
                    format_type_be(requiredResultType)
                )
            );
        }
    } else if OidIsValid(requiredResultType) {
        /* default RETURNS clause from OUT parameters */
        prorettype = requiredResultType;
        returnsSet = false;
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
            errmsg!("function result type must be specified")
        );
        /* Alternative possibility: default to RETURNS VOID */
        /* prorettype = VOIDOID; returnsSet = false; unreachable */
    }

    if trftypes_list != NIL {
        let mut lc: *mut ListCell;
        let arr: *mut Datum;
        let mut i: c_int;

        arr = palloc((list_length(trftypes_list) as Size).wrapping_mul(size_of::<Datum>()))
            as *mut Datum;
        i = 0;
        foreach!(lc, trftypes_list, {
            /* i < list_length(trftypes_list): one per element */
            *arr.add(i as usize) = ObjectIdGetDatum(lfirst_oid(lc));
            i += 1;
        });
        trftypes = construct_array_builtin(arr, list_length(trftypes_list), OIDOID as Oid);
    } else {
        /* store SQL NULL instead of empty array */
        trftypes = null_mut();
    }

    interpret_AS_clause(
        languageOid,
        language,
        funcname,
        as_clause,
        (*stmt).sql_body,
        parameterTypes_list,
        inParameterNames_list,
        &raw mut prosrc_str,
        &raw mut probin_str,
        &raw mut prosqlbody,
        (*pstate).p_sourcetext,
    );

    /*
     * Set default values for COST and ROWS depending on other parameters;
     * reject ROWS if it's not returnsSet.  NB: pg_dump knows these default
     * values, keep it in sync if you change them.
     */
    if procost < 0.0 {
        /* SQL and PL-language functions are assumed more expensive */
        if languageOid == INTERNALlanguageId as Oid || languageOid == ClanguageId as Oid {
            procost = 1.0;
        } else {
            procost = 100.0;
        }
    }
    if prorows < 0.0 {
        if returnsSet {
            prorows = 1000.0;
        } else {
            prorows = 0.0; /* dummy value if not returnsSet */
        }
    } else if !returnsSet {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("ROWS is not applicable when function does not return a set")
        );
    }

    /*
     * And now that we have all the parameters, and know we're permitted to do
     * so, go ahead and create the function.
     */
    return ProcedureCreate(
        funcname,
        namespaceId,
        (*stmt).replace,
        returnsSet,
        prorettype,
        GetUserId(),
        languageOid,
        languageValidator,
        prosrc_str, /* converted to text later */
        probin_str, /* converted to text later */
        prosqlbody,
        if (*stmt).is_procedure {
            PROKIND_PROCEDURE as c_char
        } else if isWindowFunc {
            PROKIND_WINDOW as c_char
        } else {
            PROKIND_FUNCTION as c_char
        },
        security,
        isLeakProof,
        isStrict,
        volatility,
        parallel,
        parameterTypes,
        PointerGetDatum(allParameterTypes),
        PointerGetDatum(parameterModes),
        PointerGetDatum(parameterNames),
        parameterDefaults,
        PointerGetDatum(trftypes),
        trfoids_list,
        PointerGetDatum(proconfig),
        prosupport,
        procost,
        prorows,
    );
}

/*
 * Guts of function deletion.
 *
 * Note: this is also used for aggregate deletion, since the OIDs of
 * both functions and aggregates point to pg_proc.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemoveFunctionById(funcOid: Oid) {
    pg_func!(RemoveFunctionById);
    let mut relation: Relation;
    let mut tup: HeapTuple;
    let prokind: c_char;

    /*
     * Delete the pg_proc tuple.
     */
    relation = table_open(ProcedureRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcOid));
    if !HeapTupleIsValid(tup) {
        /* should not happen */
        elog!(ERROR, "cache lookup failed for function %u", funcOid);
    }

    prokind = (*(GETSTRUCT(tup) as Form_pg_proc)).prokind;

    CatalogTupleDelete(relation, &raw mut (*tup).t_self);

    ReleaseSysCache(tup);

    table_close(relation, RowExclusiveLock);

    pgstat_drop_function(funcOid);

    /*
     * If there's a pg_aggregate tuple, delete that too.
     */
    if prokind == PROKIND_AGGREGATE as c_char {
        relation = table_open(AggregateRelationId as Oid, RowExclusiveLock);

        tup = SearchSysCache1(AGGFNOID, ObjectIdGetDatum(funcOid));
        if !HeapTupleIsValid(tup) {
            /* should not happen */
            elog!(
                ERROR,
                "cache lookup failed for pg_aggregate tuple for function %u",
                funcOid
            );
        }

        CatalogTupleDelete(relation, &raw mut (*tup).t_self);

        ReleaseSysCache(tup);

        table_close(relation, RowExclusiveLock);
    }
}

/*
 * Implements the ALTER FUNCTION utility command (except for the
 * RENAME and OWNER clauses, which are handled as part of the generic
 * ALTER framework).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterFunction(
    pstate: *mut ParseState,
    stmt: *mut AlterFunctionStmt,
) -> ObjectAddress {
    pg_func!(AlterFunction);
    let mut tup: HeapTuple;
    let funcOid: Oid;
    let procForm: Form_pg_proc;
    let is_procedure: bool;
    let rel: Relation;
    let mut l: *mut ListCell;
    let mut volatility_item: *mut DefElem = null_mut();
    let mut strict_item: *mut DefElem = null_mut();
    let mut security_def_item: *mut DefElem = null_mut();
    let mut leakproof_item: *mut DefElem = null_mut();
    let mut set_items: *mut List = NIL;
    let mut cost_item: *mut DefElem = null_mut();
    let mut rows_item: *mut DefElem = null_mut();
    let mut support_item: *mut DefElem = null_mut();
    let mut parallel_item: *mut DefElem = null_mut();
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    rel = table_open(ProcedureRelationId as Oid, RowExclusiveLock);

    funcOid = LookupFuncWithArgs((*stmt).objtype, (*stmt).func, false);

    ObjectAddressSet(&raw mut address, ProcedureRelationId as Oid, funcOid);

    tup = SearchSysCacheCopy1(PROCOID, ObjectIdGetDatum(funcOid));
    if !HeapTupleIsValid(tup) {
        /* should not happen */
        elog!(ERROR, "cache lookup failed for function %u", funcOid);
    }

    procForm = GETSTRUCT(tup) as Form_pg_proc;

    /* Permission check: must own function */
    if !object_ownercheck(ProcedureRelationId as Oid, funcOid, GetUserId()) {
        aclcheck_error(
            ACLCHECK_NOT_OWNER,
            (*stmt).objtype,
            NameListToString((*(*stmt).func).objname),
        );
    }

    if (*procForm).prokind == PROKIND_AGGREGATE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "\"%s\" is an aggregate function",
                NameListToString((*(*stmt).func).objname)
            )
        );
    }

    is_procedure = (*procForm).prokind == PROKIND_PROCEDURE as c_char;

    /* Examine requested actions. */
    foreach!(l, (*stmt).actions, {
        let defel: *mut DefElem = *lfirst(l) as *mut DefElem;

        if compute_common_attribute(
            pstate,
            is_procedure,
            defel,
            &raw mut volatility_item,
            &raw mut strict_item,
            &raw mut security_def_item,
            &raw mut leakproof_item,
            &raw mut set_items,
            &raw mut cost_item,
            &raw mut rows_item,
            &raw mut support_item,
            &raw mut parallel_item,
        ) == false
        {
            elog!(ERROR, "option \"%s\" not recognized", (*defel).defname);
        }
    });

    if !volatility_item.is_null() {
        (*procForm).provolatile = interpret_func_volatility(volatility_item);
    }
    if !strict_item.is_null() {
        (*procForm).proisstrict = boolVal((*strict_item).arg);
    }
    if !security_def_item.is_null() {
        (*procForm).prosecdef = boolVal((*security_def_item).arg);
    }
    if !leakproof_item.is_null() {
        (*procForm).proleakproof = boolVal((*leakproof_item).arg);
        if (*procForm).proleakproof && !superuser() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("only superuser can define a leakproof function")
            );
        }
    }
    if !cost_item.is_null() {
        (*procForm).procost = defGetNumeric(cost_item) as float4;
        if (*procForm).procost <= 0.0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("COST must be positive")
            );
        }
    }
    if !rows_item.is_null() {
        (*procForm).prorows = defGetNumeric(rows_item) as float4;
        if (*procForm).prorows <= 0.0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("ROWS must be positive")
            );
        }
        if !(*procForm).proretset {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("ROWS is not applicable when function does not return a set")
            );
        }
    }
    if !support_item.is_null() {
        /* interpret_func_support handles the privilege check */
        let newsupport: Oid = interpret_func_support(support_item);

        /* Add or replace dependency on support function */
        if OidIsValid((*procForm).prosupport) {
            if changeDependencyFor(
                ProcedureRelationId as Oid,
                funcOid,
                ProcedureRelationId as Oid,
                (*procForm).prosupport,
                newsupport,
            ) != 1
            {
                elog!(
                    ERROR,
                    "could not change support dependency for function %s",
                    get_func_name(funcOid)
                );
            }
        } else {
            /* uninitialized in the C */
            let mut referenced: ObjectAddress = ObjectAddress {
                classId: 0,
                objectId: 0,
                objectSubId: 0,
            };

            referenced.classId = ProcedureRelationId as Oid;
            referenced.objectId = newsupport;
            referenced.objectSubId = 0;
            recordDependencyOn(&raw const address, &raw const referenced, DEPENDENCY_NORMAL);
        }

        (*procForm).prosupport = newsupport;
    }
    if !parallel_item.is_null() {
        (*procForm).proparallel = interpret_func_parallel(parallel_item);
    }
    if !set_items.is_null() {
        let datum: Datum;
        let mut isnull: bool = false;
        let mut a: *mut ArrayType;
        /* uninitialized in the C */
        let mut repl_val: [Datum; Natts_pg_proc as usize] = [0; Natts_pg_proc as usize];
        /* uninitialized in the C */
        let mut repl_null: [bool; Natts_pg_proc as usize] = [false; Natts_pg_proc as usize];
        let mut repl_repl: [bool; Natts_pg_proc as usize];

        /* extract existing proconfig setting */
        datum = SysCacheGetAttr(
            PROCOID,
            tup,
            Anum_pg_proc_proconfig as AttrNumber,
            &raw mut isnull,
        );
        a = if isnull {
            null_mut()
        } else {
            DatumGetArrayTypeP(datum)
        };

        /* update according to each SET or RESET item, left to right */
        a = update_proconfig_value(a, set_items);

        /* update the tuple */
        /* memset(repl_repl, false, sizeof(repl_repl)); */
        repl_repl = [false; Natts_pg_proc as usize];
        repl_repl[(Anum_pg_proc_proconfig - 1) as usize] = true;

        if a.is_null() {
            repl_val[(Anum_pg_proc_proconfig - 1) as usize] = 0 as Datum;
            repl_null[(Anum_pg_proc_proconfig - 1) as usize] = true;
        } else {
            repl_val[(Anum_pg_proc_proconfig - 1) as usize] = PointerGetDatum(a);
            repl_null[(Anum_pg_proc_proconfig - 1) as usize] = false;
        }

        tup = heap_modify_tuple(
            tup,
            RelationGetDescr(rel),
            repl_val.as_ptr(),
            repl_null.as_ptr(),
            repl_repl.as_ptr(),
        );
    }
    /* DO NOT put more touches of procForm below here; it's now dangling. */

    /* Do the update */
    CatalogTupleUpdate(rel, &raw mut (*tup).t_self, tup);

    InvokeObjectPostAlterHook(ProcedureRelationId as Oid, funcOid, 0);

    table_close(rel, NoLock);
    heap_freetuple(tup);

    return address;
}

/*
 * CREATE CAST
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateCast(stmt: *mut CreateCastStmt) -> ObjectAddress {
    pg_func!(CreateCast);
    let sourcetypeid: Oid;
    let targettypeid: Oid;
    let sourcetyptype: c_char;
    let targettyptype: c_char;
    let funcid: Oid;
    let mut incastid: Oid = InvalidOid;
    let mut outcastid: Oid = InvalidOid;
    let nargs: c_int;
    let castcontext: c_char;
    let castmethod: c_char;
    let tuple: HeapTuple;
    let mut aclresult: AclResult;
    let myself: ObjectAddress;

    sourcetypeid = typenameTypeId(null_mut(), (*stmt).sourcetype);
    targettypeid = typenameTypeId(null_mut(), (*stmt).targettype);
    sourcetyptype = get_typtype(sourcetypeid);
    targettyptype = get_typtype(targettypeid);

    /* No pseudo-types allowed */
    if sourcetyptype == TYPTYPE_PSEUDO as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "source data type %s is a pseudo-type",
                TypeNameToString((*stmt).sourcetype)
            )
        );
    }

    if targettyptype == TYPTYPE_PSEUDO as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "target data type %s is a pseudo-type",
                TypeNameToString((*stmt).targettype)
            )
        );
    }

    /* Permission check */
    if !object_ownercheck(TypeRelationId as Oid, sourcetypeid, GetUserId())
        && !object_ownercheck(TypeRelationId as Oid, targettypeid, GetUserId())
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "must be owner of type %s or type %s",
                format_type_be(sourcetypeid),
                format_type_be(targettypeid)
            )
        );
    }

    aclresult = object_aclcheck(
        TypeRelationId as Oid,
        sourcetypeid,
        GetUserId(),
        ACL_USAGE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error_type(aclresult, sourcetypeid);
    }

    aclresult = object_aclcheck(
        TypeRelationId as Oid,
        targettypeid,
        GetUserId(),
        ACL_USAGE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error_type(aclresult, targettypeid);
    }

    /* Domains are allowed for historical reasons, but we warn */
    if sourcetyptype == TYPTYPE_DOMAIN as c_char {
        ereport!(
            WARNING,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("cast will be ignored because the source data type is a domain")
        );
    } else if targettyptype == TYPTYPE_DOMAIN as c_char {
        ereport!(
            WARNING,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("cast will be ignored because the target data type is a domain")
        );
    }

    /* Determine the cast method */
    if !(*stmt).func.is_null() {
        castmethod = COERCION_METHOD_FUNCTION as c_char;
    } else if (*stmt).inout {
        castmethod = COERCION_METHOD_INOUT as c_char;
    } else {
        castmethod = COERCION_METHOD_BINARY as c_char;
    }

    if castmethod == COERCION_METHOD_FUNCTION as c_char {
        let procstruct: Form_pg_proc;
        let proargtypes: *const Oid;

        funcid = LookupFuncWithArgs(OBJECT_FUNCTION, (*stmt).func, false);

        tuple = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
        if !HeapTupleIsValid(tuple) {
            elog!(ERROR, "cache lookup failed for function %u", funcid);
        }

        procstruct = GETSTRUCT(tuple) as Form_pg_proc;
        /* procstruct->proargtypes.values */
        proargtypes = (&raw const (*procstruct).proargtypes.values).cast::<Oid>();
        nargs = (*procstruct).pronargs as c_int;
        if nargs < 1 || nargs > 3 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!("cast function must take one to three arguments")
            );
        }
        if !IsBinaryCoercibleWithCast(sourcetypeid, *proargtypes.add(0), &raw mut incastid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "argument of cast function must match or be binary-coercible from source data type"
                )
            );
        }
        if nargs > 1 && *proargtypes.add(1) != INT4OID as Oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "second argument of cast function must be type %s",
                    c"integer".as_ptr()
                )
            );
        }
        if nargs > 2 && *proargtypes.add(2) != BOOLOID as Oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "third argument of cast function must be type %s",
                    c"boolean".as_ptr()
                )
            );
        }
        if !IsBinaryCoercibleWithCast((*procstruct).prorettype, targettypeid, &raw mut outcastid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "return data type of cast function must match or be binary-coercible to target data type"
                )
            );
        }

        /*
         * Restricting the volatility of a cast function may or may not be a
         * good idea in the abstract, but it definitely breaks many old
         * user-defined types.  Disable this check --- tgl 2/1/03
         */
        #[cfg(NOT_USED)]
        {
            if (*procstruct).provolatile == PROVOLATILE_VOLATILE as c_char {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("cast function must not be volatile")
                );
            }
        }
        if (*procstruct).prokind != PROKIND_FUNCTION as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!("cast function must be a normal function")
            );
        }
        if (*procstruct).proretset {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!("cast function must not return a set")
            );
        }

        ReleaseSysCache(tuple);
    } else {
        funcid = InvalidOid;
        nargs = 0;
    }

    if castmethod == COERCION_METHOD_BINARY as c_char {
        let mut typ1len: int16 = 0;
        let mut typ2len: int16 = 0;
        let mut typ1byval: bool = false;
        let mut typ2byval: bool = false;
        let mut typ1align: c_char = 0;
        let mut typ2align: c_char = 0;

        /*
         * Must be superuser to create binary-compatible casts, since
         * erroneous casts can easily crash the backend.
         */
        if !superuser() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("must be superuser to create a cast WITHOUT FUNCTION")
            );
        }

        /*
         * Also, insist that the types match as to size, alignment, and
         * pass-by-value attributes; this provides at least a crude check that
         * they have similar representations.  A pair of types that fail this
         * test should certainly not be equated.
         */
        get_typlenbyvalalign(
            sourcetypeid,
            &raw mut typ1len,
            &raw mut typ1byval,
            &raw mut typ1align,
        );
        get_typlenbyvalalign(
            targettypeid,
            &raw mut typ2len,
            &raw mut typ2byval,
            &raw mut typ2align,
        );
        if typ1len != typ2len || typ1byval != typ2byval || typ1align != typ2align {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!("source and target data types are not physically compatible")
            );
        }

        /*
         * We know that composite, array, range and enum types are never
         * binary-compatible with each other.  They all have OIDs embedded in
         * them.
         *
         * Theoretically you could build a user-defined base type that is
         * binary-compatible with such a type.  But we disallow it anyway, as
         * in practice such a cast is surely a mistake.  You can always work
         * around that by writing a cast function.
         *
         * NOTE: if we ever have a kind of container type that doesn't need to
         * be rejected for this reason, we'd likely need to recursively apply
         * all of these same checks to the contained type(s).
         */
        if sourcetyptype == TYPTYPE_COMPOSITE as c_char
            || targettyptype == TYPTYPE_COMPOSITE as c_char
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!("composite data types are not binary-compatible")
            );
        }

        if OidIsValid(get_element_type(sourcetypeid)) || OidIsValid(get_element_type(targettypeid))
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!("array data types are not binary-compatible")
            );
        }

        if sourcetyptype == TYPTYPE_RANGE as c_char
            || targettyptype == TYPTYPE_RANGE as c_char
            || sourcetyptype == TYPTYPE_MULTIRANGE as c_char
            || targettyptype == TYPTYPE_MULTIRANGE as c_char
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!("range data types are not binary-compatible")
            );
        }

        if sourcetyptype == TYPTYPE_ENUM as c_char || targettyptype == TYPTYPE_ENUM as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!("enum data types are not binary-compatible")
            );
        }

        /*
         * We also disallow creating binary-compatibility casts involving
         * domains.  Casting from a domain to its base type is already
         * allowed, and casting the other way ought to go through domain
         * coercion to permit constraint checking.  Again, if you're intent on
         * having your own semantics for that, create a no-op cast function.
         *
         * NOTE: if we were to relax this, the above checks for composites
         * etc. would have to be modified to look through domains to their
         * base types.
         */
        if sourcetyptype == TYPTYPE_DOMAIN as c_char || targettyptype == TYPTYPE_DOMAIN as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!("domain data types must not be marked binary-compatible")
            );
        }
    }

    /*
     * Allow source and target types to be same only for length coercion
     * functions.  We assume a multi-arg function does length coercion.
     */
    if sourcetypeid == targettypeid && nargs < 2 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("source data type and target data type are the same")
        );
    }

    /* convert CoercionContext enum to char value for castcontext */
    match (*stmt).context {
        COERCION_IMPLICIT => {
            castcontext = COERCION_CODE_IMPLICIT as c_char;
        }
        COERCION_ASSIGNMENT => {
            castcontext = COERCION_CODE_ASSIGNMENT as c_char;
        }
        /* COERCION_PLPGSQL is intentionally not covered here */
        COERCION_EXPLICIT => {
            castcontext = COERCION_CODE_EXPLICIT as c_char;
        }
        _ => {
            elog!(
                ERROR,
                "unrecognized CoercionContext: %d",
                (*stmt).context as c_int
            );
            /* castcontext = 0; keep compiler quiet: unreachable */
        }
    }

    myself = CastCreate(
        sourcetypeid,
        targettypeid,
        funcid,
        incastid,
        outcastid,
        castcontext,
        castmethod,
        DEPENDENCY_NORMAL,
    );
    return myself;
}

unsafe fn check_transform_function(procstruct: Form_pg_proc) {
    pg_func!(check_transform_function);
    if (*procstruct).provolatile == PROVOLATILE_VOLATILE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("transform function must not be volatile")
        );
    }
    if (*procstruct).prokind != PROKIND_FUNCTION as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("transform function must be a normal function")
        );
    }
    if (*procstruct).proretset {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("transform function must not return a set")
        );
    }
    if (*procstruct).pronargs != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("transform function must take one argument")
        );
    }
    /* procstruct->proargtypes.values[0] */
    if *(&raw const (*procstruct).proargtypes.values).cast::<Oid>() != INTERNALOID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!(
                "first argument of transform function must be type %s",
                c"internal".as_ptr()
            )
        );
    }
}

/*
 * CREATE TRANSFORM
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateTransform(stmt: *mut CreateTransformStmt) -> ObjectAddress {
    pg_func!(CreateTransform);
    let typeid: Oid;
    let typtype: c_char;
    let langid: Oid;
    let fromsqlfuncid: Oid;
    let tosqlfuncid: Oid;
    let mut aclresult: AclResult;
    let mut procstruct: Form_pg_proc;
    /* uninitialized in the C */
    let mut values: [Datum; Natts_pg_transform as usize] = [0; Natts_pg_transform as usize];
    let nulls: [bool; Natts_pg_transform as usize] = [false; Natts_pg_transform as usize];
    let mut replaces: [bool; Natts_pg_transform as usize] = [false; Natts_pg_transform as usize];
    let transformid: Oid;
    let mut tuple: HeapTuple;
    let newtuple: HeapTuple;
    let relation: Relation;
    /* uninitialized in the C */
    let mut myself: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    /* uninitialized in the C */
    let mut referenced: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let addrs: *mut ObjectAddresses;
    let is_replace: bool;

    /*
     * Get the type
     */
    typeid = typenameTypeId(null_mut(), (*stmt).type_name);
    typtype = get_typtype(typeid);

    if typtype == TYPTYPE_PSEUDO as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "data type %s is a pseudo-type",
                TypeNameToString((*stmt).type_name)
            )
        );
    }

    if typtype == TYPTYPE_DOMAIN as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "data type %s is a domain",
                TypeNameToString((*stmt).type_name)
            )
        );
    }

    if !object_ownercheck(TypeRelationId as Oid, typeid, GetUserId()) {
        aclcheck_error_type(ACLCHECK_NOT_OWNER, typeid);
    }

    aclresult = object_aclcheck(
        TypeRelationId as Oid,
        typeid,
        GetUserId(),
        ACL_USAGE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error_type(aclresult, typeid);
    }

    /*
     * Get the language
     */
    langid = get_language_oid((*stmt).lang, false);

    aclresult = object_aclcheck(
        LanguageRelationId as Oid,
        langid,
        GetUserId(),
        ACL_USAGE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_LANGUAGE, (*stmt).lang);
    }

    /*
     * Get the functions
     */
    if !(*stmt).fromsql.is_null() {
        fromsqlfuncid = LookupFuncWithArgs(OBJECT_FUNCTION, (*stmt).fromsql, false);

        if !object_ownercheck(ProcedureRelationId as Oid, fromsqlfuncid, GetUserId()) {
            aclcheck_error(
                ACLCHECK_NOT_OWNER,
                OBJECT_FUNCTION,
                NameListToString((*(*stmt).fromsql).objname),
            );
        }

        aclresult = object_aclcheck(
            ProcedureRelationId as Oid,
            fromsqlfuncid,
            GetUserId(),
            ACL_EXECUTE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error(
                aclresult,
                OBJECT_FUNCTION,
                NameListToString((*(*stmt).fromsql).objname),
            );
        }

        tuple = SearchSysCache1(PROCOID, ObjectIdGetDatum(fromsqlfuncid));
        if !HeapTupleIsValid(tuple) {
            elog!(ERROR, "cache lookup failed for function %u", fromsqlfuncid);
        }
        procstruct = GETSTRUCT(tuple) as Form_pg_proc;
        if (*procstruct).prorettype != INTERNALOID as Oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!(
                    "return data type of FROM SQL function must be %s",
                    c"internal".as_ptr()
                )
            );
        }
        check_transform_function(procstruct);
        ReleaseSysCache(tuple);
    } else {
        fromsqlfuncid = InvalidOid;
    }

    if !(*stmt).tosql.is_null() {
        tosqlfuncid = LookupFuncWithArgs(OBJECT_FUNCTION, (*stmt).tosql, false);

        if !object_ownercheck(ProcedureRelationId as Oid, tosqlfuncid, GetUserId()) {
            aclcheck_error(
                ACLCHECK_NOT_OWNER,
                OBJECT_FUNCTION,
                NameListToString((*(*stmt).tosql).objname),
            );
        }

        aclresult = object_aclcheck(
            ProcedureRelationId as Oid,
            tosqlfuncid,
            GetUserId(),
            ACL_EXECUTE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error(
                aclresult,
                OBJECT_FUNCTION,
                NameListToString((*(*stmt).tosql).objname),
            );
        }

        tuple = SearchSysCache1(PROCOID, ObjectIdGetDatum(tosqlfuncid));
        if !HeapTupleIsValid(tuple) {
            elog!(ERROR, "cache lookup failed for function %u", tosqlfuncid);
        }
        procstruct = GETSTRUCT(tuple) as Form_pg_proc;
        if (*procstruct).prorettype != typeid {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!("return data type of TO SQL function must be the transform data type")
            );
        }
        check_transform_function(procstruct);
        ReleaseSysCache(tuple);
    } else {
        tosqlfuncid = InvalidOid;
    }

    /*
     * Ready to go
     */
    values[(Anum_pg_transform_trftype - 1) as usize] = ObjectIdGetDatum(typeid);
    values[(Anum_pg_transform_trflang - 1) as usize] = ObjectIdGetDatum(langid);
    values[(Anum_pg_transform_trffromsql - 1) as usize] = ObjectIdGetDatum(fromsqlfuncid);
    values[(Anum_pg_transform_trftosql - 1) as usize] = ObjectIdGetDatum(tosqlfuncid);

    relation = table_open(TransformRelationId as Oid, RowExclusiveLock);

    tuple = SearchSysCache2(
        TRFTYPELANG,
        ObjectIdGetDatum(typeid),
        ObjectIdGetDatum(langid),
    );
    if HeapTupleIsValid(tuple) {
        let form: Form_pg_transform = GETSTRUCT(tuple) as Form_pg_transform;

        if !(*stmt).replace {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!(
                    "transform for type %s language \"%s\" already exists",
                    format_type_be(typeid),
                    (*stmt).lang
                )
            );
        }

        replaces[(Anum_pg_transform_trffromsql - 1) as usize] = true;
        replaces[(Anum_pg_transform_trftosql - 1) as usize] = true;

        newtuple = heap_modify_tuple(
            tuple,
            RelationGetDescr(relation),
            values.as_ptr(),
            nulls.as_ptr(),
            replaces.as_ptr(),
        );
        CatalogTupleUpdate(relation, &raw mut (*newtuple).t_self, newtuple);

        transformid = (*form).oid;
        ReleaseSysCache(tuple);
        is_replace = true;
    } else {
        transformid = GetNewOidWithIndex(
            relation,
            TransformOidIndexId as Oid,
            Anum_pg_transform_oid as AttrNumber,
        );
        values[(Anum_pg_transform_oid - 1) as usize] = ObjectIdGetDatum(transformid);
        newtuple = heap_form_tuple(RelationGetDescr(relation), values.as_ptr(), nulls.as_ptr());
        CatalogTupleInsert(relation, newtuple);
        is_replace = false;
    }

    if is_replace {
        deleteDependencyRecordsFor(TransformRelationId as Oid, transformid, true);
    }

    addrs = new_object_addresses();

    /* make dependency entries */
    ObjectAddressSet(&raw mut myself, TransformRelationId as Oid, transformid);

    /* dependency on language */
    ObjectAddressSet(&raw mut referenced, LanguageRelationId as Oid, langid);
    add_exact_object_address(&raw const referenced, addrs);

    /* dependency on type */
    ObjectAddressSet(&raw mut referenced, TypeRelationId as Oid, typeid);
    add_exact_object_address(&raw const referenced, addrs);

    /* dependencies on functions */
    if OidIsValid(fromsqlfuncid) {
        ObjectAddressSet(
            &raw mut referenced,
            ProcedureRelationId as Oid,
            fromsqlfuncid,
        );
        add_exact_object_address(&raw const referenced, addrs);
    }
    if OidIsValid(tosqlfuncid) {
        ObjectAddressSet(&raw mut referenced, ProcedureRelationId as Oid, tosqlfuncid);
        add_exact_object_address(&raw const referenced, addrs);
    }

    record_object_address_dependencies(&raw const myself, addrs, DEPENDENCY_NORMAL);
    free_object_addresses(addrs);

    /* dependency on extension */
    recordDependencyOnCurrentExtension(&raw const myself, is_replace);

    /* Post creation hook for new transform */
    InvokeObjectPostCreateHook(TransformRelationId as Oid, transformid, 0);

    heap_freetuple(newtuple);

    table_close(relation, RowExclusiveLock);

    return myself;
}

/*
 * get_transform_oid - given type OID and language OID, look up a transform OID
 *
 * If missing_ok is false, throw an error if the transform is not found.  If
 * true, just return InvalidOid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_transform_oid(type_id: Oid, lang_id: Oid, missing_ok: bool) -> Oid {
    pg_func!(get_transform_oid);
    let oid: Oid;

    oid = GetSysCacheOid2(
        TRFTYPELANG,
        Anum_pg_transform_oid as AttrNumber,
        ObjectIdGetDatum(type_id),
        ObjectIdGetDatum(lang_id),
    );
    if !OidIsValid(oid) && !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "transform for type %s language \"%s\" does not exist",
                format_type_be(type_id),
                get_language_name(lang_id, false)
            )
        );
    }
    return oid;
}

/*
 * Subroutine for ALTER FUNCTION/AGGREGATE SET SCHEMA/RENAME
 *
 * Is there a function with the given name and signature already in the given
 * namespace?  If so, raise an appropriate error message.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn IsThereFunctionInNamespace(
    proname: *const c_char,
    pronargs: c_int,
    proargtypes: *mut oidvector,
    nspOid: Oid,
) {
    pg_func!(IsThereFunctionInNamespace);
    /* check for duplicate name (more friendly than unique-index failure) */
    if SearchSysCacheExists3(
        PROCNAMEARGSNSP,
        CStringGetDatum(proname),
        PointerGetDatum(proargtypes),
        ObjectIdGetDatum(nspOid),
    ) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_FUNCTION),
            errmsg!(
                "function %s already exists in schema \"%s\"",
                funcname_signature_string(
                    proname,
                    pronargs,
                    NIL,
                    /* proargtypes->values */
                    (&raw const (*proargtypes).values).cast::<Oid>()
                ),
                get_namespace_name(nspOid)
            )
        );
    }
}

/*
 * ExecuteDoStmt
 *		Execute inline procedural-language code
 *
 * See at ExecuteCallStmt() about the atomic argument.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecuteDoStmt(pstate: *mut ParseState, stmt: *mut DoStmt, atomic: bool) {
    pg_func!(ExecuteDoStmt);
    let codeblock: *mut InlineCodeBlock = makeNode::<InlineCodeBlock>(T_InlineCodeBlock);
    let mut arg: *mut ListCell;
    let mut as_item: *mut DefElem = null_mut();
    let mut language_item: *mut DefElem = null_mut();
    let language: *mut c_char;
    let laninline: Oid;
    let languageTuple: HeapTuple;
    let languageStruct: Form_pg_language;

    /* Process options we got from gram.y */
    foreach!(arg, (*stmt).args, {
        let defel: *mut DefElem = *lfirst(arg) as *mut DefElem;

        if strcmp((*defel).defname, c"as".as_ptr()) == 0 {
            if !as_item.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            as_item = defel;
        } else if strcmp((*defel).defname, c"language".as_ptr()) == 0 {
            if !language_item.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            language_item = defel;
        } else {
            elog!(ERROR, "option \"%s\" not recognized", (*defel).defname);
        }
    });

    if !as_item.is_null() {
        (*codeblock).source_text = strVal((*as_item).arg);
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("no inline code specified")
        );
    }

    /* if LANGUAGE option wasn't specified, use the default */
    if !language_item.is_null() {
        language = strVal((*language_item).arg);
    } else {
        language = c"plpgsql".as_ptr() as *mut c_char;
    }

    /* Look up the language and validate permissions */
    languageTuple = SearchSysCache1(LANGNAME, PointerGetDatum(language));
    if !HeapTupleIsValid(languageTuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("language \"%s\" does not exist", language),
            if extension_file_exists(language) {
                errhint!("Use CREATE EXTENSION to load the language into the database.")
            } else {
                0
            }
        );
    }

    languageStruct = GETSTRUCT(languageTuple) as Form_pg_language;
    (*codeblock).langOid = (*languageStruct).oid;
    (*codeblock).langIsTrusted = (*languageStruct).lanpltrusted;
    (*codeblock).atomic = atomic;

    if (*languageStruct).lanpltrusted {
        /* if trusted language, need USAGE privilege */
        let aclresult: AclResult;

        aclresult = object_aclcheck(
            LanguageRelationId as Oid,
            (*codeblock).langOid,
            GetUserId(),
            ACL_USAGE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error(
                aclresult,
                OBJECT_LANGUAGE,
                NameStr(&raw const (*languageStruct).lanname),
            );
        }
    } else {
        /* if untrusted language, must be superuser */
        if !superuser() {
            aclcheck_error(
                ACLCHECK_NO_PRIV,
                OBJECT_LANGUAGE,
                NameStr(&raw const (*languageStruct).lanname),
            );
        }
    }

    /* get the handler function's OID */
    laninline = (*languageStruct).laninline;
    if !OidIsValid(laninline) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "language \"%s\" does not support inline code execution",
                NameStr(&raw const (*languageStruct).lanname)
            )
        );
    }

    ReleaseSysCache(languageTuple);

    /* execute the inline handler */
    OidFunctionCall1(laninline, PointerGetDatum(codeblock));
}

/*
 * Execute CALL statement
 *
 * Inside a top-level CALL statement, transaction-terminating commands such as
 * COMMIT or a PL-specific equivalent are allowed.  The terminology in the SQL
 * standard is that CALL establishes a non-atomic execution context.  Most
 * other commands establish an atomic execution context, in which transaction
 * control actions are not allowed.  If there are nested executions of CALL,
 * we want to track the execution context recursively, so that the nested
 * CALLs can also do transaction control.  Note, however, that for example in
 * CALL -> SELECT -> CALL, the second call cannot do transaction control,
 * because the SELECT in between establishes an atomic execution context.
 *
 * So when ExecuteCallStmt() is called from the top level, we pass in atomic =
 * false (recall that that means transactions = yes).  We then create a
 * CallContext node with content atomic = false, which is passed in the
 * fcinfo->context field to the procedure invocation.  The language
 * implementation should then take appropriate measures to allow or prevent
 * transaction commands based on that information, e.g., call
 * SPI_connect_ext(SPI_OPT_NONATOMIC).  The language should also pass on the
 * atomic flag to any nested invocations to CALL.
 *
 * The expression data structures and execution context that we create
 * within this function are children of the portalContext of the Portal
 * that the CALL utility statement runs in.  Therefore, any pass-by-ref
 * values that we're passing to the procedure will survive transaction
 * commits that might occur inside the procedure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecuteCallStmt(
    stmt: *mut CallStmt,
    params: ParamListInfo,
    atomic: bool,
    dest: *mut DestReceiver,
) {
    pg_func!(ExecuteCallStmt);
    LOCAL_FCINFO!(fcinfo, FUNC_MAX_ARGS);
    let mut lc: *mut ListCell;
    let fexpr: *mut FuncExpr;
    let nargs: c_int;
    let mut i: c_int;
    let aclresult: AclResult;
    let mut flinfo: MaybeUninit<FmgrInfo> = MaybeUninit::uninit();
    let callcontext: *mut CallContext;
    let estate: *mut EState;
    let econtext: *mut ExprContext;
    let tp: HeapTuple;
    let mut fcusage: MaybeUninit<PgStat_FunctionCallUsage> = MaybeUninit::uninit();
    let retval: Datum;

    fexpr = (*stmt).funcexpr;
    Assert!(!fexpr.is_null());
    Assert!(IsA(fexpr, T_FuncExpr));

    aclresult = object_aclcheck(
        ProcedureRelationId as Oid,
        (*fexpr).funcid,
        GetUserId(),
        ACL_EXECUTE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_PROCEDURE, get_func_name((*fexpr).funcid));
    }

    /* Prep the context object we'll pass to the procedure */
    callcontext = makeNode::<CallContext>(T_CallContext);
    (*callcontext).atomic = atomic;

    tp = SearchSysCache1(PROCOID, ObjectIdGetDatum((*fexpr).funcid));
    if !HeapTupleIsValid(tp) {
        elog!(
            ERROR,
            "cache lookup failed for function %u",
            (*fexpr).funcid
        );
    }

    /*
     * If proconfig is set we can't allow transaction commands because of the
     * way the GUC stacking works: The transaction boundary would have to pop
     * the proconfig setting off the stack.  That restriction could be lifted
     * by redesigning the GUC nesting mechanism a bit.
     */
    if !heap_attisnull(tp, Anum_pg_proc_proconfig, null_mut()) {
        (*callcontext).atomic = true;
    }

    /*
     * In security definer procedures, we can't allow transaction commands.
     * StartTransaction() insists that the security context stack is empty,
     * and AbortTransaction() resets the security context.  This could be
     * reorganized, but right now it doesn't work.
     */
    if (*(GETSTRUCT(tp) as Form_pg_proc)).prosecdef {
        (*callcontext).atomic = true;
    }

    ReleaseSysCache(tp);

    /* safety check; see ExecInitFunc() */
    nargs = list_length((*fexpr).args);
    if nargs > FUNC_MAX_ARGS {
        ereport!(
            ERROR,
            errcode(ERRCODE_TOO_MANY_ARGUMENTS),
            errmsg_plural!(
                "cannot pass more than %d argument to a procedure",
                "cannot pass more than %d arguments to a procedure",
                FUNC_MAX_ARGS as core::ffi::c_ulong,
                FUNC_MAX_ARGS
            )
        );
    }

    /* Initialize function call structure */
    InvokeFunctionExecuteHook((*fexpr).funcid);
    fmgr_info((*fexpr).funcid, flinfo.as_mut_ptr());
    fmgr_info_set_expr(fexpr as *mut Node, flinfo.as_mut_ptr());
    InitFunctionCallInfoData(
        fcinfo,
        flinfo.as_mut_ptr(),
        nargs as c_short,
        (*fexpr).inputcollid,
        callcontext as *mut Node,
        null_mut(),
    );

    /*
     * Evaluate procedure arguments inside a suitable execution context.  Note
     * we can't free this context till the procedure returns.
     */
    estate = CreateExecutorState();
    (*estate).es_param_list_info = params;
    econtext = CreateExprContext(estate);

    /*
     * If we're called in non-atomic context, we also have to ensure that the
     * argument expressions run with an up-to-date snapshot.  Our caller will
     * have provided a current snapshot in atomic contexts, but not in
     * non-atomic contexts, because the possibility of a COMMIT/ROLLBACK
     * destroying the snapshot makes higher-level management too complicated.
     */
    if !atomic {
        PushActiveSnapshot(GetTransactionSnapshot());
    }

    i = 0;
    foreach!(lc, (*fexpr).args, {
        let exprstate: *mut ExprState;
        let val: Datum;
        let mut isnull: bool = false;

        exprstate = ExecPrepareExpr(*lfirst(lc) as *mut Expr, estate);

        val = ExecEvalExprSwitchContext(exprstate, econtext, &raw mut isnull);

        /* i < nargs <= FUNC_MAX_ARGS, checked above */
        (*(*fcinfo).args.as_mut_ptr().add(i as usize)).value = val;
        (*(*fcinfo).args.as_mut_ptr().add(i as usize)).isnull = isnull;

        i += 1;
    });

    /* Get rid of temporary snapshot for arguments, if we made one */
    if !atomic {
        PopActiveSnapshot();
    }

    /* Here we actually call the procedure */
    pgstat_init_function_usage(fcinfo, fcusage.as_mut_ptr());
    retval = FunctionCallInvoke(fcinfo);
    pgstat_end_function_usage(fcusage.as_mut_ptr(), true);

    /* Handle the procedure's outputs */
    if (*fexpr).funcresulttype == VOIDOID as Oid {
        /* do nothing */
    } else if (*fexpr).funcresulttype == RECORDOID as Oid {
        /* send tuple to client */
        let td: HeapTupleHeader;
        let tupType: Oid;
        let tupTypmod: int32;
        let retdesc: TupleDesc;
        /* uninitialized in the C */
        let mut rettupdata: HeapTupleData = core::mem::zeroed();
        let tstate: *mut TupOutputState;
        let slot: *mut TupleTableSlot;

        if (*fcinfo).isnull {
            elog!(ERROR, "procedure returned null record");
        }

        /*
         * Ensure there's an active snapshot whilst we execute whatever's
         * involved here.  Note that this is *not* sufficient to make the
         * world safe for TOAST pointers to be included in the returned data:
         * the referenced data could have gone away while we didn't hold a
         * snapshot.  Hence, it's incumbent on PLs that can do COMMIT/ROLLBACK
         * to not return TOAST pointers, unless those pointers were fetched
         * after the last COMMIT/ROLLBACK in the procedure.
         *
         * XXX that is a really nasty, hard-to-test requirement.  Is there a
         * way to remove it?
         */
        EnsurePortalSnapshotExists();

        td = DatumGetHeapTupleHeader(retval);
        tupType = HeapTupleHeaderGetTypeId(td);
        tupTypmod = HeapTupleHeaderGetTypMod(td);
        retdesc = lookup_rowtype_tupdesc(tupType, tupTypmod);

        tstate = begin_tup_output_tupdesc(dest, retdesc, &raw const TTSOpsHeapTuple);

        rettupdata.t_len = HeapTupleHeaderGetDatumLength(td);
        ItemPointerSetInvalid(&raw mut rettupdata.t_self);
        rettupdata.t_tableOid = InvalidOid;
        rettupdata.t_data = td;

        slot = ExecStoreHeapTuple(&raw mut rettupdata, (*tstate).slot, false);
        (*(*tstate).dest).receiveSlot.unwrap_unchecked()(slot, (*tstate).dest);

        end_tup_output(tstate);

        ReleaseTupleDesc(retdesc);
    } else {
        elog!(
            ERROR,
            "unexpected result type for procedure: %u",
            (*fexpr).funcresulttype
        );
    }

    FreeExecutorState(estate);
}

/*
 * Construct the tuple descriptor for a CALL statement return
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CallStmtResultDesc(stmt: *mut CallStmt) -> TupleDesc {
    pg_func!(CallStmtResultDesc);
    let fexpr: *mut FuncExpr;
    let tuple: HeapTuple;
    let tupdesc: TupleDesc;

    fexpr = (*stmt).funcexpr;

    tuple = SearchSysCache1(PROCOID, ObjectIdGetDatum((*fexpr).funcid));
    if !HeapTupleIsValid(tuple) {
        elog!(
            ERROR,
            "cache lookup failed for procedure %u",
            (*fexpr).funcid
        );
    }

    tupdesc = build_function_result_tupdesc_t(tuple);

    ReleaseSysCache(tuple);

    /*
     * The result of build_function_result_tupdesc_t has the right column
     * names, but it just has the declared output argument types, which is the
     * wrong thing in polymorphic cases.  Get the correct types by examining
     * stmt->outargs.  We intentionally keep the atttypmod as -1 and the
     * attcollation as the type's default, since that's always the appropriate
     * thing for function outputs; there's no point in considering any
     * additional info available from outargs.  Note that tupdesc is null if
     * there are no outargs.
     */
    if !tupdesc.is_null() {
        Assert!((*tupdesc).natts == list_length((*stmt).outargs));
        let mut i: c_int = 0;
        while i < (*tupdesc).natts {
            let att: Form_pg_attribute = TupleDescAttr(tupdesc, i);
            let outarg: *mut Node = list_nth((*stmt).outargs, i) as *mut Node;

            /* i + 1 <= natts, an AttrNumber */
            TupleDescInitEntry(
                tupdesc,
                (i + 1) as AttrNumber,
                NameStr(&raw const (*att).attname),
                exprType(outarg),
                -1,
                0,
            );
            i += 1;
        }
        TupleDescFinalize(tupdesc);
    }

    return tupdesc;
}
