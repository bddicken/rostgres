/*-------------------------------------------------------------------------
 *
 * aggregatecmds.rs
 *
 *	  Routines for aggregate-manipulation commands
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/aggregatecmds.rs
 *
 * DESCRIPTION
 *	  The "DefineAggregate" routine takes the parse tree and picks out the
 *	  appropriate arguments/flags, passing the results to the
 *	  "AggregateCreate" routine (in src/backend/catalog), which does the
 *	  actual catalog-munging.  DefineAggregate also verifies the permission of
 *	  the user to execute the command.
 *
 * Ported from aggregatecmds.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::ptr::null_mut;

use pg_sys::libc::strcmp;
use pg_sys::*;

pg_check_decl!(DefineAggregate(_, _, _, _, _, _));

/*
 *	DefineAggregate
 *
 * "oldstyle" signals the old (pre-8.2) style where the aggregate input type
 * is specified by a BASETYPE element in the parameters.  Otherwise,
 * "args" is a pair, whose first element is a list of FunctionParameter structs
 * defining the agg's arguments (both direct and aggregated), and whose second
 * element is an Integer node with the number of direct args, or -1 if this
 * isn't an ordered-set aggregate.
 * "parameters" is a list of DefElem representing the agg's definition clauses.
 */
#[allow(clippy::if_same_then_else)] /* the C's obsolete spellings, kept as separate branches */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DefineAggregate(
    pstate: *mut ParseState,
    name: *mut List,
    mut args: *mut List,
    oldstyle: bool,
    parameters: *mut List,
    replace: bool,
) -> ObjectAddress {
    pg_func!(DefineAggregate);

    /* uninitialized in the C; filled in by the callee */
    let mut aggName: *mut c_char = null_mut();
    let aggNamespace: Oid;
    let aclresult: AclResult;
    let mut aggKind: c_char = AGGKIND_NORMAL as c_char;
    let mut transfuncName: *mut List = NIL;
    let mut finalfuncName: *mut List = NIL;
    let mut combinefuncName: *mut List = NIL;
    let mut serialfuncName: *mut List = NIL;
    let mut deserialfuncName: *mut List = NIL;
    let mut mtransfuncName: *mut List = NIL;
    let mut minvtransfuncName: *mut List = NIL;
    let mut mfinalfuncName: *mut List = NIL;
    let mut finalfuncExtraArgs: bool = false;
    let mut mfinalfuncExtraArgs: bool = false;
    let mut finalfuncModify: c_char = 0;
    let mut mfinalfuncModify: c_char = 0;
    let mut sortoperatorName: *mut List = NIL;
    let mut supportfuncName: *mut List = NIL;
    let mut baseType: *mut TypeName = null_mut();
    let mut transType: *mut TypeName = null_mut();
    let mut mtransType: *mut TypeName = null_mut();
    let mut transSpace: int32 = 0;
    let mut mtransSpace: int32 = 0;
    let mut initval: *mut c_char = null_mut();
    let mut minitval: *mut c_char = null_mut();
    let mut parallel: *mut c_char = null_mut();
    let numArgs: c_int;
    let mut numDirectArgs: c_int = 0;
    /* uninitialized in the C; filled in by the callee in the new style */
    let mut parameterTypes: *mut oidvector = null_mut();
    /* uninitialized in the C; filled in by the callee in the new style */
    let mut allParameterTypes: *mut ArrayType = null_mut();
    /* uninitialized in the C; filled in by the callee in the new style */
    let mut parameterModes: *mut ArrayType = null_mut();
    /* uninitialized in the C; filled in by the callee in the new style */
    let mut parameterNames: *mut ArrayType = null_mut();
    /* uninitialized in the C; filled in by the callee in the new style */
    let mut parameterDefaults: *mut List = NIL;
    /* uninitialized in the C; filled in by the callee in the new style */
    let mut variadicArgType: Oid = InvalidOid;
    let transTypeId: Oid;
    let mut mtransTypeId: Oid = InvalidOid;
    let transTypeType: c_char;
    let mut mtransTypeType: c_char = 0;
    let mut proparallel: c_char = PROPARALLEL_UNSAFE as c_char;
    let mut pl: *mut ListCell;

    /* Convert list of names to a name and namespace */
    aggNamespace = QualifiedNameGetCreationNamespace(name, &raw mut aggName);

    /* Check we have creation rights in target namespace */
    aclresult = object_aclcheck(
        NamespaceRelationId as Oid,
        aggNamespace,
        GetUserId(),
        ACL_CREATE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_SCHEMA, get_namespace_name(aggNamespace));
    }

    /* Deconstruct the output of the aggr_args grammar production */
    if !oldstyle {
        Assert!(list_length(args) == 2);
        numDirectArgs = intVal(*lsecond(args));
        if numDirectArgs >= 0 {
            aggKind = AGGKIND_ORDERED_SET as c_char;
        } else {
            numDirectArgs = 0;
        }
        args = linitial_node::<List>(T_List, args);
    }

    /* Examine aggregate's definition clauses */
    foreach!(pl, parameters, {
        let defel: *mut DefElem = lfirst_node::<DefElem>(T_DefElem, pl);

        /*
         * sfunc1, stype1, and initcond1 are accepted as obsolete spellings
         * for sfunc, stype, initcond.
         */
        if strcmp((*defel).defname, c"sfunc".as_ptr()) == 0 {
            transfuncName = defGetQualifiedName(defel);
        } else if strcmp((*defel).defname, c"sfunc1".as_ptr()) == 0 {
            transfuncName = defGetQualifiedName(defel);
        } else if strcmp((*defel).defname, c"finalfunc".as_ptr()) == 0 {
            finalfuncName = defGetQualifiedName(defel);
        } else if strcmp((*defel).defname, c"combinefunc".as_ptr()) == 0 {
            combinefuncName = defGetQualifiedName(defel);
        } else if strcmp((*defel).defname, c"serialfunc".as_ptr()) == 0 {
            serialfuncName = defGetQualifiedName(defel);
        } else if strcmp((*defel).defname, c"deserialfunc".as_ptr()) == 0 {
            deserialfuncName = defGetQualifiedName(defel);
        } else if strcmp((*defel).defname, c"msfunc".as_ptr()) == 0 {
            mtransfuncName = defGetQualifiedName(defel);
        } else if strcmp((*defel).defname, c"minvfunc".as_ptr()) == 0 {
            minvtransfuncName = defGetQualifiedName(defel);
        } else if strcmp((*defel).defname, c"mfinalfunc".as_ptr()) == 0 {
            mfinalfuncName = defGetQualifiedName(defel);
        } else if strcmp((*defel).defname, c"finalfunc_extra".as_ptr()) == 0 {
            finalfuncExtraArgs = defGetBoolean(defel);
        } else if strcmp((*defel).defname, c"mfinalfunc_extra".as_ptr()) == 0 {
            mfinalfuncExtraArgs = defGetBoolean(defel);
        } else if strcmp((*defel).defname, c"finalfunc_modify".as_ptr()) == 0 {
            finalfuncModify = extractModify(defel);
        } else if strcmp((*defel).defname, c"mfinalfunc_modify".as_ptr()) == 0 {
            mfinalfuncModify = extractModify(defel);
        } else if strcmp((*defel).defname, c"sortop".as_ptr()) == 0 {
            sortoperatorName = defGetQualifiedName(defel);
        } else if strcmp((*defel).defname, c"support".as_ptr()) == 0 {
            supportfuncName = defGetQualifiedName(defel);
        } else if strcmp((*defel).defname, c"basetype".as_ptr()) == 0 {
            baseType = defGetTypeName(defel);
        } else if strcmp((*defel).defname, c"hypothetical".as_ptr()) == 0 {
            if defGetBoolean(defel) {
                if aggKind == AGGKIND_NORMAL as c_char {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                        errmsg!("only ordered-set aggregates can be hypothetical")
                    );
                }
                aggKind = AGGKIND_HYPOTHETICAL as c_char;
            }
        } else if strcmp((*defel).defname, c"stype".as_ptr()) == 0 {
            transType = defGetTypeName(defel);
        } else if strcmp((*defel).defname, c"stype1".as_ptr()) == 0 {
            transType = defGetTypeName(defel);
        } else if strcmp((*defel).defname, c"sspace".as_ptr()) == 0 {
            transSpace = defGetInt32(defel);
        } else if strcmp((*defel).defname, c"mstype".as_ptr()) == 0 {
            mtransType = defGetTypeName(defel);
        } else if strcmp((*defel).defname, c"msspace".as_ptr()) == 0 {
            mtransSpace = defGetInt32(defel);
        } else if strcmp((*defel).defname, c"initcond".as_ptr()) == 0 {
            initval = defGetString(defel);
        } else if strcmp((*defel).defname, c"initcond1".as_ptr()) == 0 {
            initval = defGetString(defel);
        } else if strcmp((*defel).defname, c"minitcond".as_ptr()) == 0 {
            minitval = defGetString(defel);
        } else if strcmp((*defel).defname, c"parallel".as_ptr()) == 0 {
            parallel = defGetString(defel);
        } else {
            ereport!(
                WARNING,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "aggregate attribute \"%s\" not recognized",
                    (*defel).defname
                )
            );
        }
    });

    /*
     * make sure we have our required definitions
     */
    if transType.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
            errmsg!("aggregate stype must be specified")
        );
    }
    if transfuncName == NIL {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
            errmsg!("aggregate sfunc must be specified")
        );
    }

    /*
     * if mtransType is given, mtransfuncName and minvtransfuncName must be as
     * well; if not, then none of the moving-aggregate options should have
     * been given.
     */
    if !mtransType.is_null() {
        if mtransfuncName == NIL {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!("aggregate msfunc must be specified when mstype is specified")
            );
        }
        if minvtransfuncName == NIL {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!("aggregate minvfunc must be specified when mstype is specified")
            );
        }
    } else {
        if mtransfuncName != NIL {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!("aggregate msfunc must not be specified without mstype")
            );
        }
        if minvtransfuncName != NIL {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!("aggregate minvfunc must not be specified without mstype")
            );
        }
        if mfinalfuncName != NIL {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!("aggregate mfinalfunc must not be specified without mstype")
            );
        }
        if mtransSpace != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!("aggregate msspace must not be specified without mstype")
            );
        }
        if !minitval.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!("aggregate minitcond must not be specified without mstype")
            );
        }
    }

    /*
     * Default values for modify flags can only be determined once we know the
     * aggKind.
     */
    if finalfuncModify == 0 {
        finalfuncModify = if aggKind == AGGKIND_NORMAL as c_char {
            AGGMODIFY_READ_ONLY as c_char
        } else {
            AGGMODIFY_READ_WRITE as c_char
        };
    }
    if mfinalfuncModify == 0 {
        mfinalfuncModify = if aggKind == AGGKIND_NORMAL as c_char {
            AGGMODIFY_READ_ONLY as c_char
        } else {
            AGGMODIFY_READ_WRITE as c_char
        };
    }

    /*
     * look up the aggregate's input datatype(s).
     */
    if oldstyle {
        /*
         * Old style: use basetype parameter.  This supports aggregates of
         * zero or one input, with input type ANY meaning zero inputs.
         *
         * Historically we allowed the command to look like basetype = 'ANY'
         * so we must do a case-insensitive comparison for the name ANY. Ugh.
         */
        /* uninitialized in the C */
        let mut aggArgTypes: [Oid; 1] = [0; 1];

        if baseType.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!("aggregate input type must be specified")
            );
        }

        if pg_strcasecmp(TypeNameToString(baseType), c"ANY".as_ptr()) == 0 {
            numArgs = 0;
            aggArgTypes[0] = InvalidOid;
        } else {
            numArgs = 1;
            aggArgTypes[0] = typenameTypeId(null_mut(), baseType);
        }
        parameterTypes = buildoidvector(aggArgTypes.as_ptr(), numArgs);
        allParameterTypes = null_mut();
        parameterModes = null_mut();
        parameterNames = null_mut();
        parameterDefaults = NIL;
        variadicArgType = InvalidOid;
    } else {
        /*
         * New style: args is a list of FunctionParameters (possibly zero of
         * 'em).  We share functioncmds.c's code for processing them.
         */
        /* uninitialized in the C */
        let mut requiredResultType: Oid = InvalidOid;

        if !baseType.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!("basetype is redundant with aggregate input type specification")
            );
        }

        numArgs = list_length(args);
        interpret_function_parameter_list(
            pstate,
            args,
            InvalidOid,
            OBJECT_AGGREGATE,
            &raw mut parameterTypes,
            null_mut(),
            &raw mut allParameterTypes,
            &raw mut parameterModes,
            &raw mut parameterNames,
            null_mut(),
            &raw mut parameterDefaults,
            &raw mut variadicArgType,
            &raw mut requiredResultType,
        );
        /* Parameter defaults are not currently allowed by the grammar */
        Assert!(parameterDefaults == NIL);
        /* There shouldn't have been any OUT parameters, either */
        Assert!(requiredResultType == InvalidOid);
    }

    /*
     * look up the aggregate's transtype.
     *
     * transtype can't be a pseudo-type, since we need to be able to store
     * values of the transtype.  However, we can allow polymorphic transtype
     * in some cases (AggregateCreate will check).  Also, we allow "internal"
     * for functions that want to pass pointers to private data structures;
     * but allow that only to superusers, since you could crash the system (or
     * worse) by connecting up incompatible internal-using functions in an
     * aggregate.
     */
    transTypeId = typenameTypeId(null_mut(), transType);
    transTypeType = get_typtype(transTypeId);
    if transTypeType == TYPTYPE_PSEUDO as c_char && !IsPolymorphicType(transTypeId) {
        if transTypeId == INTERNALOID as Oid && superuser() {
            /* okay */
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!(
                    "aggregate transition data type cannot be %s",
                    format_type_be(transTypeId)
                )
            );
        }
    }

    if !serialfuncName.is_null() && !deserialfuncName.is_null() {
        /*
         * Serialization is only needed/allowed for transtype INTERNAL.
         */
        if transTypeId != INTERNALOID as Oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                errmsg!(
                    "serialization functions may be specified only when the aggregate transition data type is %s",
                    format_type_be(INTERNALOID as Oid)
                )
            );
        }
    } else if !serialfuncName.is_null() || !deserialfuncName.is_null() {
        /*
         * Cannot specify one function without the other.
         */
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
            errmsg!("must specify both or neither of serialization and deserialization functions")
        );
    }

    /*
     * If a moving-aggregate transtype is specified, look that up.  Same
     * restrictions as for transtype.
     */
    if !mtransType.is_null() {
        mtransTypeId = typenameTypeId(null_mut(), mtransType);
        mtransTypeType = get_typtype(mtransTypeId);
        if mtransTypeType == TYPTYPE_PSEUDO as c_char && !IsPolymorphicType(mtransTypeId) {
            if mtransTypeId == INTERNALOID as Oid && superuser() {
                /* okay */
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                    errmsg!(
                        "aggregate transition data type cannot be %s",
                        format_type_be(mtransTypeId)
                    )
                );
            }
        }
    }

    /*
     * If we have an initval, and it's not for a pseudotype (particularly a
     * polymorphic type), make sure it's acceptable to the type's input
     * function.  We will store the initval as text, because the input
     * function isn't necessarily immutable (consider "now" for timestamp),
     * and we want to use the runtime not creation-time interpretation of the
     * value.  However, if it's an incorrect value it seems much more
     * user-friendly to complain at CREATE AGGREGATE time.
     */
    if !initval.is_null() && transTypeType != TYPTYPE_PSEUDO as c_char {
        /* uninitialized in the C */
        let mut typinput: Oid = InvalidOid;
        /* uninitialized in the C */
        let mut typioparam: Oid = InvalidOid;

        getTypeInputInfo(transTypeId, &raw mut typinput, &raw mut typioparam);
        let _ = OidInputFunctionCall(typinput, initval, typioparam, -1);
    }

    /*
     * Likewise for moving-aggregate initval.
     */
    if !minitval.is_null() && mtransTypeType != TYPTYPE_PSEUDO as c_char {
        /* uninitialized in the C */
        let mut typinput: Oid = InvalidOid;
        /* uninitialized in the C */
        let mut typioparam: Oid = InvalidOid;

        getTypeInputInfo(mtransTypeId, &raw mut typinput, &raw mut typioparam);
        let _ = OidInputFunctionCall(typinput, minitval, typioparam, -1);
    }

    if !parallel.is_null() {
        if strcmp(parallel, c"safe".as_ptr()) == 0 {
            proparallel = PROPARALLEL_SAFE as c_char;
        } else if strcmp(parallel, c"restricted".as_ptr()) == 0 {
            proparallel = PROPARALLEL_RESTRICTED as c_char;
        } else if strcmp(parallel, c"unsafe".as_ptr()) == 0 {
            proparallel = PROPARALLEL_UNSAFE as c_char;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("parameter \"parallel\" must be SAFE, RESTRICTED, or UNSAFE")
            );
        }
    }

    /*
     * Most of the argument-checking is done inside of AggregateCreate
     */
    AggregateCreate(
        aggName,      /* aggregate name */
        aggNamespace, /* namespace */
        replace,
        aggKind,
        numArgs,
        numDirectArgs,
        parameterTypes,
        PointerGetDatum(allParameterTypes),
        PointerGetDatum(parameterModes),
        PointerGetDatum(parameterNames),
        parameterDefaults,
        variadicArgType,
        transfuncName,     /* step function name */
        finalfuncName,     /* final function name */
        combinefuncName,   /* combine function name */
        serialfuncName,    /* serial function name */
        deserialfuncName,  /* deserial function name */
        mtransfuncName,    /* fwd trans function name */
        minvtransfuncName, /* inv trans function name */
        mfinalfuncName,    /* final function name */
        finalfuncExtraArgs,
        mfinalfuncExtraArgs,
        finalfuncModify,
        mfinalfuncModify,
        sortoperatorName, /* sort operator name */
        supportfuncName,  /* planner support func name */
        transTypeId,      /* transition data type */
        transSpace,       /* transition space */
        mtransTypeId,     /* transition data type */
        mtransSpace,      /* transition space */
        initval,          /* initial condition */
        minitval,         /* initial condition */
        proparallel,      /* parallel safe? */
    )
}

/*
 * Convert the string form of [m]finalfunc_modify to the catalog representation
 */
unsafe fn extractModify(defel: *mut DefElem) -> c_char {
    pg_func!(extractModify);

    let val: *mut c_char = defGetString(defel);

    if strcmp(val, c"read_only".as_ptr()) == 0 {
        return AGGMODIFY_READ_ONLY as c_char;
    }
    if strcmp(val, c"shareable".as_ptr()) == 0 {
        return AGGMODIFY_SHAREABLE as c_char;
    }
    if strcmp(val, c"read_write".as_ptr()) == 0 {
        return AGGMODIFY_READ_WRITE as c_char;
    }
    ereport!(
        ERROR,
        errcode(ERRCODE_SYNTAX_ERROR),
        errmsg!(
            "parameter \"%s\" must be READ_ONLY, SHAREABLE, or READ_WRITE",
            (*defel).defname
        )
    );
    /* return 0; keep compiler quiet: not reached, ereport(ERROR) does not return */
}
