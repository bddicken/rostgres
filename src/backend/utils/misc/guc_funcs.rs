/*--------------------------------------------------------------------
 *
 * guc_funcs.rs
 *
 * SQL commands and SQL-accessible functions related to GUC variables.
 *
 *
 * Copyright (c) 2000-2026, PostgreSQL Global Development Group
 * Written by Peter Eisentraut <peter_e@gmx.net>.
 *
 * IDENTIFICATION
 *	  src/backend/utils/misc/guc_funcs.rs
 *
 * Ported from guc_funcs.c.
 *
 *--------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, size_of_val};
use core::ptr::{null, null_mut};

use pg_sys::libc::{memset, strcmp};
use pg_sys::*;

pg_check_decl!(ExecSetVariableStmt(_, _));
pg_check_decl!(ExtractSetVariableArgs(_));
pg_check_decl!(SetPGVariable(_, _, _));
pg_check_decl!(set_config_by_name(_));
pg_check_decl!(GetPGVariable(_, _));
pg_check_decl!(GetPGVariableResultDesc(_));
pg_check_decl!(pg_settings_get_flags(_));
pg_check_decl!(ConfigOptionIsVisible(_));
pg_check_decl!(show_config_by_name(_));
pg_check_decl!(show_config_by_name_missing_ok(_));
pg_check_decl!(show_all_settings(_));
pg_check_decl!(show_all_file_settings(_));

/* (the C's prototypes of the static functions: not needed in Rust) */

/*
 * SET command
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecSetVariableStmt(stmt: *mut VariableSetStmt, isTopLevel: bool) {
    pg_func!(ExecSetVariableStmt);
    let action: GucAction = if (*stmt).is_local {
        GUC_ACTION_LOCAL
    } else {
        GUC_ACTION_SET
    };

    /*
     * Workers synchronize these parameters at the start of the parallel
     * operation; then, we block SET during the operation.
     */
    if IsInParallelMode() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TRANSACTION_STATE),
            errmsg!("cannot set parameters during a parallel operation")
        );
    }

    match (*stmt).kind {
        VAR_SET_VALUE | VAR_SET_CURRENT => {
            if (*stmt).is_local {
                WarnNoTransactionBlock(isTopLevel, c"SET LOCAL".as_ptr());
            }
            let _ = set_config_option(
                (*stmt).name,
                ExtractSetVariableArgs(stmt),
                if superuser() { PGC_SUSET } else { PGC_USERSET },
                PGC_S_SESSION,
                action,
                true,
                0,
                false,
            );
        }
        VAR_SET_MULTI => {
            /*
             * Special-case SQL syntaxes.  The TRANSACTION and SESSION
             * CHARACTERISTICS cases effectively set more than one variable
             * per statement.  TRANSACTION SNAPSHOT only takes one argument,
             * but we put it here anyway since it's a special case and not
             * related to any GUC variable.
             */
            if strcmp((*stmt).name, c"TRANSACTION".as_ptr()) == 0 {
                let mut head: *mut ListCell;

                WarnNoTransactionBlock(isTopLevel, c"SET TRANSACTION".as_ptr());

                foreach!(head, (*stmt).args, {
                    let item: *mut DefElem = *lfirst(head) as *mut DefElem;

                    if strcmp((*item).defname, c"transaction_isolation".as_ptr()) == 0 {
                        SetPGVariable(
                            c"transaction_isolation".as_ptr(),
                            list_make1((*item).arg),
                            (*stmt).is_local,
                        );
                    } else if strcmp((*item).defname, c"transaction_read_only".as_ptr()) == 0 {
                        SetPGVariable(
                            c"transaction_read_only".as_ptr(),
                            list_make1((*item).arg),
                            (*stmt).is_local,
                        );
                    } else if strcmp((*item).defname, c"transaction_deferrable".as_ptr()) == 0 {
                        SetPGVariable(
                            c"transaction_deferrable".as_ptr(),
                            list_make1((*item).arg),
                            (*stmt).is_local,
                        );
                    } else {
                        elog!(
                            ERROR,
                            "unexpected SET TRANSACTION element: %s",
                            (*item).defname
                        );
                    }
                });
            } else if strcmp((*stmt).name, c"SESSION CHARACTERISTICS".as_ptr()) == 0 {
                let mut head: *mut ListCell;

                foreach!(head, (*stmt).args, {
                    let item: *mut DefElem = *lfirst(head) as *mut DefElem;

                    if strcmp((*item).defname, c"transaction_isolation".as_ptr()) == 0 {
                        SetPGVariable(
                            c"default_transaction_isolation".as_ptr(),
                            list_make1((*item).arg),
                            (*stmt).is_local,
                        );
                    } else if strcmp((*item).defname, c"transaction_read_only".as_ptr()) == 0 {
                        SetPGVariable(
                            c"default_transaction_read_only".as_ptr(),
                            list_make1((*item).arg),
                            (*stmt).is_local,
                        );
                    } else if strcmp((*item).defname, c"transaction_deferrable".as_ptr()) == 0 {
                        SetPGVariable(
                            c"default_transaction_deferrable".as_ptr(),
                            list_make1((*item).arg),
                            (*stmt).is_local,
                        );
                    } else {
                        elog!(ERROR, "unexpected SET SESSION element: %s", (*item).defname);
                    }
                });
            } else if strcmp((*stmt).name, c"TRANSACTION SNAPSHOT".as_ptr()) == 0 {
                let con: *mut A_Const = linitial_node::<A_Const>(T_A_Const, (*stmt).args);

                if (*stmt).is_local {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!("SET LOCAL TRANSACTION SNAPSHOT is not implemented")
                    );
                }

                WarnNoTransactionBlock(isTopLevel, c"SET TRANSACTION".as_ptr());
                ImportSnapshot(strVal(&raw const (*con).val));
            } else {
                elog!(ERROR, "unexpected SET MULTI element: %s", (*stmt).name);
            }
        }
        /* VAR_SET_DEFAULT falls through to VAR_RESET: the code is duplicated */
        VAR_SET_DEFAULT => {
            if (*stmt).is_local {
                WarnNoTransactionBlock(isTopLevel, c"SET LOCAL".as_ptr());
            }
            /* pg_fallthrough; */
            let _ = set_config_option(
                (*stmt).name,
                null(),
                if superuser() { PGC_SUSET } else { PGC_USERSET },
                PGC_S_SESSION,
                action,
                true,
                0,
                false,
            );
        }
        VAR_RESET => {
            let _ = set_config_option(
                (*stmt).name,
                null(),
                if superuser() { PGC_SUSET } else { PGC_USERSET },
                PGC_S_SESSION,
                action,
                true,
                0,
                false,
            );
        }
        VAR_RESET_ALL => {
            ResetAllOptions();
        }
        _ => {}
    }

    /* Invoke the post-alter hook for setting this GUC variable, by name. */
    InvokeObjectPostAlterHookArgStr(
        ParameterAclRelationId as Oid,
        (*stmt).name,
        ACL_SET as c_int,
        (*stmt).kind as Oid,
        false,
    );
}

/*
 * Get the value to assign for a VariableSetStmt, or NULL if it's RESET.
 * The result is palloc'd.
 *
 * This is exported for use by actions such as ALTER ROLE SET.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExtractSetVariableArgs(stmt: *mut VariableSetStmt) -> *mut c_char {
    match (*stmt).kind {
        VAR_SET_VALUE => flatten_set_variable_args((*stmt).name, (*stmt).args),
        VAR_SET_CURRENT => GetConfigOptionByName((*stmt).name, null_mut(), false),
        _ => null_mut(),
    }
}

/*
 * flatten_set_variable_args
 *		Given a parsenode List as emitted by the grammar for SET,
 *		convert to the flat string representation used by GUC.
 *
 * We need to be told the name of the variable the args are for, because
 * the flattening rules vary (ugh).
 *
 * The result is NULL if args is NIL (i.e., SET ... TO DEFAULT), otherwise
 * a palloc'd string.
 */
unsafe fn flatten_set_variable_args(name: *const c_char, args: *mut List) -> *mut c_char {
    pg_func!(flatten_set_variable_args);
    let record: *mut config_generic;
    let flags: c_int;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let mut l: *mut ListCell;

    /* Fast path if just DEFAULT */
    if args.is_null() {
        return null_mut();
    }

    /*
     * Get flags for the variable; if it's not known, use default flags.
     * (Caller might throw error later, but not our business to do so here.)
     */
    record = find_option(name, false, true, WARNING as c_int);
    if !record.is_null() {
        flags = (*record).flags;
    } else {
        flags = 0;
    }

    /*
     * Handle special cases for list input.
     */
    if (flags & GUC_LIST_INPUT as c_int) != 0 {
        /* NULL represents an empty list. */
        if list_length(args) == 1 {
            let arg: *mut Node = *linitial(args) as *mut Node;

            if IsA(arg, T_A_Const) && (*(arg as *mut A_Const)).isnull {
                return pstrdup(c"".as_ptr());
            }
        }
    } else {
        /* Complain if list input and non-list variable. */
        if list_length(args) != 1 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("SET %s takes only one argument", name)
            );
        }
    }

    initStringInfo(buf.as_mut_ptr());

    /*
     * Each list member may be a plain A_Const node, or an A_Const within a
     * TypeCast; the latter case is supported only for ConstInterval arguments
     * (for SET TIME ZONE).
     */
    foreach!(l, args, {
        let mut arg: *mut Node = *lfirst(l) as *mut Node;
        let val: *mut c_char;
        let mut typeName: *mut TypeName = null_mut();
        let con: *mut A_Const;

        if l != list_head(args) {
            appendStringInfoString(buf.as_mut_ptr(), c", ".as_ptr());
        }

        if IsA(arg, T_TypeCast) {
            let tc: *mut TypeCast = arg as *mut TypeCast;

            arg = (*tc).arg;
            typeName = (*tc).typeName;
        }

        if !IsA(arg, T_A_Const) {
            elog!(ERROR, "unrecognized node type: %d", nodeTag(arg) as c_int);
        }
        con = arg as *mut A_Const;

        /* Complain if NULL is used with a non-list variable. */
        if (*con).isnull {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("NULL is an invalid value for %s", name)
            );
        }

        match nodeTag(&raw const (*con).val) {
            T_Integer => {
                appendStringInfo!(buf.as_mut_ptr(), "%d", intVal(&raw const (*con).val));
            }
            T_Float => {
                /* represented as a string, so just copy it */
                appendStringInfoString(
                    buf.as_mut_ptr(),
                    (*castNode::<Float, _>(T_Float, &raw const (*con).val)).fval,
                );
            }
            T_String => {
                val = strVal(&raw const (*con).val);
                if !typeName.is_null() {
                    /*
                     * Must be a ConstInterval argument for TIME ZONE. Coerce
                     * to interval and back to normalize the value and account
                     * for any typmod.
                     */
                    let mut typoid: Oid = InvalidOid;
                    let mut typmod: int32 = 0;
                    let interval: Datum;
                    let intervalout: *mut c_char;

                    /* gram.y ensures this is only reachable for TIME ZONE */
                    Assert!((flags & GUC_LIST_QUOTE as c_int) == 0);

                    typenameTypeIdAndMod(null_mut(), typeName, &raw mut typoid, &raw mut typmod);
                    Assert!(typoid == INTERVALOID as Oid);

                    interval = DirectFunctionCall3(
                        interval_in,
                        CStringGetDatum(val),
                        ObjectIdGetDatum(InvalidOid),
                        Int32GetDatum(typmod),
                    );

                    intervalout = DatumGetCString(DirectFunctionCall1(interval_out, interval));
                    appendStringInfo!(buf.as_mut_ptr(), "INTERVAL '%s'", intervalout);
                } else {
                    /*
                     * Plain string literal or identifier.  For quote mode,
                     * quote it if it's not a vanilla identifier.
                     */
                    if (flags & GUC_LIST_QUOTE as c_int) != 0 {
                        appendStringInfoString(buf.as_mut_ptr(), quote_identifier(val));
                    } else {
                        appendStringInfoString(buf.as_mut_ptr(), val);
                    }
                }
            }
            _ => {
                elog!(
                    ERROR,
                    "unrecognized node type: %d",
                    nodeTag(&raw const (*con).val) as c_int
                );
            }
        }
    });

    (*buf.as_mut_ptr()).data
}

/*
 * SetPGVariable - SET command exported as an easily-C-callable function.
 *
 * This provides access to SET TO value, as well as SET TO DEFAULT (expressed
 * by passing args == NIL), but not SET FROM CURRENT functionality.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetPGVariable(name: *const c_char, args: *mut List, is_local: bool) {
    let argstring: *mut c_char = flatten_set_variable_args(name, args);

    /* Note SET DEFAULT (argstring == NULL) is equivalent to RESET */
    let _ = set_config_option(
        name,
        argstring,
        if superuser() { PGC_SUSET } else { PGC_USERSET },
        PGC_S_SESSION,
        if is_local {
            GUC_ACTION_LOCAL
        } else {
            GUC_ACTION_SET
        },
        true,
        0,
        false,
    );
}

/*
 * SET command wrapped as a SQL callable function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn set_config_by_name(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(set_config_by_name);
    let name: *mut c_char;
    let value: *mut c_char;
    let new_value: *mut c_char;
    let is_local: bool;

    if PG_ARGISNULL(fcinfo, 0) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
            errmsg!("SET requires parameter name")
        );
    }

    /* Get the GUC variable name */
    name = TextDatumGetCString(PG_GETARG_DATUM(fcinfo, 0));

    /* Get the desired value or set to NULL for a reset request */
    if PG_ARGISNULL(fcinfo, 1) {
        value = null_mut();
    } else {
        value = TextDatumGetCString(PG_GETARG_DATUM(fcinfo, 1));
    }

    /*
     * Get the desired state of is_local. Default to false if provided value
     * is NULL
     */
    if PG_ARGISNULL(fcinfo, 2) {
        is_local = false;
    } else {
        is_local = PG_GETARG_BOOL(fcinfo, 2);
    }

    /* Note SET DEFAULT (argstring == NULL) is equivalent to RESET */
    let _ = set_config_option(
        name,
        value,
        if superuser() { PGC_SUSET } else { PGC_USERSET },
        PGC_S_SESSION,
        if is_local {
            GUC_ACTION_LOCAL
        } else {
            GUC_ACTION_SET
        },
        true,
        0,
        false,
    );

    /* get the new current value */
    new_value = GetConfigOptionByName(name, null_mut(), false);

    /* Convert return string to text */
    PointerGetDatum(cstring_to_text(new_value))
}

/*
 * SHOW command
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetPGVariable(name: *const c_char, dest: *mut DestReceiver) {
    if guc_name_compare(name, c"all".as_ptr()) == 0 {
        ShowAllGUCConfig(dest);
    } else {
        ShowGUCConfigOption(name, dest);
    }
}

/*
 * Get a tuple descriptor for SHOW's result
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetPGVariableResultDesc(name: *const c_char) -> TupleDesc {
    let tupdesc: TupleDesc;

    if guc_name_compare(name, c"all".as_ptr()) == 0 {
        /* need a tuple descriptor representing three TEXT columns */
        tupdesc = CreateTemplateTupleDesc(3);
        TupleDescInitEntry(
            tupdesc,
            1 as AttrNumber,
            c"name".as_ptr(),
            TEXTOID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            2 as AttrNumber,
            c"setting".as_ptr(),
            TEXTOID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            3 as AttrNumber,
            c"description".as_ptr(),
            TEXTOID as Oid,
            -1,
            0,
        );
    } else {
        let mut varname: *const c_char = null();

        /* Get the canonical spelling of name */
        let _ = GetConfigOptionByName(name, &raw mut varname, false);

        /* need a tuple descriptor representing a single TEXT column */
        tupdesc = CreateTemplateTupleDesc(1);
        TupleDescInitEntry(tupdesc, 1 as AttrNumber, varname, TEXTOID as Oid, -1, 0);
    }
    TupleDescFinalize(tupdesc);
    tupdesc
}

/*
 * SHOW one variable
 */
unsafe fn ShowGUCConfigOption(name: *const c_char, dest: *mut DestReceiver) {
    let tstate: *mut TupOutputState;
    let tupdesc: TupleDesc;
    let mut varname: *const c_char = null();
    let value: *mut c_char;

    /* Get the value and canonical spelling of name */
    value = GetConfigOptionByName(name, &raw mut varname, false);

    /* need a tuple descriptor representing a single TEXT column */
    tupdesc = CreateTemplateTupleDesc(1);
    TupleDescInitBuiltinEntry(tupdesc, 1 as AttrNumber, varname, TEXTOID as Oid, -1, 0);
    TupleDescFinalize(tupdesc);

    /* prepare for projection of tuples */
    tstate = begin_tup_output_tupdesc(dest, tupdesc, &raw const TTSOpsVirtual);

    /* Send it */
    do_text_output_oneline(tstate, value);

    end_tup_output(tstate);
}

/*
 * SHOW ALL command
 */
unsafe fn ShowAllGUCConfig(dest: *mut DestReceiver) {
    let guc_vars: *mut *mut config_generic;
    let mut num_vars: c_int = 0;
    let tstate: *mut TupOutputState;
    let tupdesc: TupleDesc;
    let mut values: [Datum; 3] = [0; 3];
    let mut isnull: [bool; 3] = [false, false, false];

    /* collect the variables, in sorted order */
    guc_vars = get_guc_variables(&raw mut num_vars);

    /* need a tuple descriptor representing three TEXT columns */
    tupdesc = CreateTemplateTupleDesc(3);
    TupleDescInitBuiltinEntry(
        tupdesc,
        1 as AttrNumber,
        c"name".as_ptr(),
        TEXTOID as Oid,
        -1,
        0,
    );
    TupleDescInitBuiltinEntry(
        tupdesc,
        2 as AttrNumber,
        c"setting".as_ptr(),
        TEXTOID as Oid,
        -1,
        0,
    );
    TupleDescInitBuiltinEntry(
        tupdesc,
        3 as AttrNumber,
        c"description".as_ptr(),
        TEXTOID as Oid,
        -1,
        0,
    );
    TupleDescFinalize(tupdesc);

    /* prepare for projection of tuples */
    tstate = begin_tup_output_tupdesc(dest, tupdesc, &raw const TTSOpsVirtual);

    let mut i: c_int = 0;
    while i < num_vars {
        let conf: *mut config_generic = *guc_vars.offset(i as isize);
        let setting: *mut c_char;

        /* skip if marked NO_SHOW_ALL */
        if ((*conf).flags & GUC_NO_SHOW_ALL as c_int) != 0 {
            i += 1;
            continue;
        }

        /* return only options visible to the current user */
        if !ConfigOptionIsVisible(conf) {
            i += 1;
            continue;
        }

        /* assign to the values array */
        values[0] = PointerGetDatum(cstring_to_text((*conf).name));

        setting = ShowGUCOption(conf, true);
        if !setting.is_null() {
            values[1] = PointerGetDatum(cstring_to_text(setting));
            isnull[1] = false;
        } else {
            values[1] = PointerGetDatum(null::<c_void>());
            isnull[1] = true;
        }

        if !(*conf).short_desc.is_null() {
            values[2] = PointerGetDatum(cstring_to_text((*conf).short_desc));
            isnull[2] = false;
        } else {
            values[2] = PointerGetDatum(null::<c_void>());
            isnull[2] = true;
        }

        /* send it to dest */
        do_tup_output(tstate, values.as_ptr(), isnull.as_ptr());

        /* clean up */
        pfree(DatumGetPointer(values[0]));
        if !setting.is_null() {
            pfree(setting as *mut c_void);
            pfree(DatumGetPointer(values[1]));
        }
        if !(*conf).short_desc.is_null() {
            pfree(DatumGetPointer(values[2]));
        }
        i += 1;
    }

    end_tup_output(tstate);
}

/*
 * Return some of the flags associated to the specified GUC in the shape of
 * a text array, and NULL if it does not exist.  An empty array is returned
 * if the GUC exists without any meaningful flags to show.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_settings_get_flags(fcinfo: FunctionCallInfo) -> Datum {
    /* #define MAX_GUC_FLAGS	6 */
    const MAX_GUC_FLAGS: c_int = 6;
    let varname: *mut c_char = TextDatumGetCString(PG_GETARG_DATUM(fcinfo, 0));
    let record: *mut config_generic;
    let mut cnt: c_int = 0;
    let mut flags: [Datum; MAX_GUC_FLAGS as usize] = [0; MAX_GUC_FLAGS as usize];
    let a: *mut ArrayType;

    record = find_option(varname, false, true, ERROR as c_int);

    /* return NULL if no such variable */
    if record.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    if ((*record).flags & GUC_EXPLAIN as c_int) != 0 {
        flags[cnt as usize] = CStringGetTextDatum(c"EXPLAIN".as_ptr());
        cnt += 1;
    }
    if ((*record).flags & GUC_NO_RESET as c_int) != 0 {
        flags[cnt as usize] = CStringGetTextDatum(c"NO_RESET".as_ptr());
        cnt += 1;
    }
    if ((*record).flags & GUC_NO_RESET_ALL as c_int) != 0 {
        flags[cnt as usize] = CStringGetTextDatum(c"NO_RESET_ALL".as_ptr());
        cnt += 1;
    }
    if ((*record).flags & GUC_NO_SHOW_ALL as c_int) != 0 {
        flags[cnt as usize] = CStringGetTextDatum(c"NO_SHOW_ALL".as_ptr());
        cnt += 1;
    }
    if ((*record).flags & GUC_NOT_IN_SAMPLE as c_int) != 0 {
        flags[cnt as usize] = CStringGetTextDatum(c"NOT_IN_SAMPLE".as_ptr());
        cnt += 1;
    }
    if ((*record).flags & GUC_RUNTIME_COMPUTED as c_int) != 0 {
        flags[cnt as usize] = CStringGetTextDatum(c"RUNTIME_COMPUTED".as_ptr());
        cnt += 1;
    }

    Assert!(cnt <= MAX_GUC_FLAGS);

    /* Returns the record as Datum */
    a = construct_array_builtin(flags.as_mut_ptr(), cnt, TEXTOID as Oid);
    PointerGetDatum(a)
}

/*
 * Return whether or not the GUC variable is visible to the current user.
 */
#[unsafe(no_mangle)]
#[allow(clippy::needless_bool)] /* the C's if (...) return false; else return true; */
pub unsafe extern "C" fn ConfigOptionIsVisible(conf: *const config_generic) -> bool {
    if ((*conf).flags & GUC_SUPERUSER_ONLY as c_int) != 0
        && !has_privs_of_role(GetUserId(), ROLE_PG_READ_ALL_SETTINGS as Oid)
    {
        false
    } else {
        true
    }
}

/* config_group_names[i], config_type_names[i] and the like: arrays of unknown size */
#[inline(always)]
unsafe fn name_at(names: *const [*const c_char; 0], i: c_uint) -> *const c_char {
    *names.cast::<*const c_char>().add(i as usize)
}

/*
 * Extract fields to show in pg_settings for given variable.
 */
unsafe fn GetConfigOptionValues(conf: *const config_generic, values: *mut *const c_char) {
    let mut buffer: [c_char; 256] = [0; 256];

    /* first get the generic attributes */

    /* name */
    *values.add(0) = (*conf).name;

    /* setting: use ShowGUCOption in order to avoid duplicating the logic */
    *values.add(1) = ShowGUCOption(conf, false);

    /* unit, if any (NULL is fine) */
    *values.add(2) = get_config_unit_name((*conf).flags);

    /* group */
    *values.add(3) = gettext(name_at(
        &raw const config_group_names,
        (*conf).group as c_uint,
    ));

    /* short_desc */
    *values.add(4) = if !(*conf).short_desc.is_null() {
        gettext((*conf).short_desc)
    } else {
        null_mut()
    };

    /* extra_desc */
    *values.add(5) = if !(*conf).long_desc.is_null() {
        gettext((*conf).long_desc)
    } else {
        null_mut()
    };

    /* context */
    *values.add(6) = name_at(&raw const GucContext_Names, (*conf).context as c_uint);

    /* vartype */
    *values.add(7) = name_at(&raw const config_type_names, (*conf).vartype as c_uint);

    /* source */
    *values.add(8) = name_at(&raw const GucSource_Names, (*conf).source as c_uint);

    /* now get the type specific attributes */
    match (*conf).vartype {
        PGC_BOOL => {
            let lconf: *const config_bool = &raw const (*conf).__bindgen_anon_1._bool;

            /* min_val */
            *values.add(9) = null();

            /* max_val */
            *values.add(10) = null();

            /* enumvals */
            *values.add(11) = null();

            /* boot_val */
            *values.add(12) = pstrdup(if (*lconf).boot_val {
                c"on".as_ptr()
            } else {
                c"off".as_ptr()
            });

            /* reset_val */
            *values.add(13) = pstrdup(if (*lconf).reset_val {
                c"on".as_ptr()
            } else {
                c"off".as_ptr()
            });
        }

        PGC_INT => {
            let lconf: *const config_int = &raw const (*conf).__bindgen_anon_1._int;

            /* min_val */
            snprintf!(
                buffer.as_mut_ptr(),
                size_of_val(&buffer) as _,
                "%d",
                (*lconf).min
            );
            *values.add(9) = pstrdup(buffer.as_ptr());

            /* max_val */
            snprintf!(
                buffer.as_mut_ptr(),
                size_of_val(&buffer) as _,
                "%d",
                (*lconf).max
            );
            *values.add(10) = pstrdup(buffer.as_ptr());

            /* enumvals */
            *values.add(11) = null();

            /* boot_val */
            snprintf!(
                buffer.as_mut_ptr(),
                size_of_val(&buffer) as _,
                "%d",
                (*lconf).boot_val
            );
            *values.add(12) = pstrdup(buffer.as_ptr());

            /* reset_val */
            snprintf!(
                buffer.as_mut_ptr(),
                size_of_val(&buffer) as _,
                "%d",
                (*lconf).reset_val
            );
            *values.add(13) = pstrdup(buffer.as_ptr());
        }

        PGC_REAL => {
            let lconf: *const config_real = &raw const (*conf).__bindgen_anon_1._real;

            /* min_val */
            snprintf!(
                buffer.as_mut_ptr(),
                size_of_val(&buffer) as _,
                "%g",
                (*lconf).min
            );
            *values.add(9) = pstrdup(buffer.as_ptr());

            /* max_val */
            snprintf!(
                buffer.as_mut_ptr(),
                size_of_val(&buffer) as _,
                "%g",
                (*lconf).max
            );
            *values.add(10) = pstrdup(buffer.as_ptr());

            /* enumvals */
            *values.add(11) = null();

            /* boot_val */
            snprintf!(
                buffer.as_mut_ptr(),
                size_of_val(&buffer) as _,
                "%g",
                (*lconf).boot_val
            );
            *values.add(12) = pstrdup(buffer.as_ptr());

            /* reset_val */
            snprintf!(
                buffer.as_mut_ptr(),
                size_of_val(&buffer) as _,
                "%g",
                (*lconf).reset_val
            );
            *values.add(13) = pstrdup(buffer.as_ptr());
        }

        PGC_STRING => {
            let lconf: *const config_string = &raw const (*conf).__bindgen_anon_1._string;

            /* min_val */
            *values.add(9) = null();

            /* max_val */
            *values.add(10) = null();

            /* enumvals */
            *values.add(11) = null();

            /* boot_val */
            if (*lconf).boot_val.is_null() {
                *values.add(12) = null();
            } else {
                *values.add(12) = pstrdup((*lconf).boot_val);
            }

            /* reset_val */
            if (*lconf).reset_val.is_null() {
                *values.add(13) = null();
            } else {
                *values.add(13) = pstrdup((*lconf).reset_val);
            }
        }

        PGC_ENUM => {
            let lconf: *const config_enum = &raw const (*conf).__bindgen_anon_1._enum;

            /* min_val */
            *values.add(9) = null();

            /* max_val */
            *values.add(10) = null();

            /* enumvals */

            /*
             * NOTE! enumvals with double quotes in them are not
             * supported!
             */
            *values.add(11) =
                config_enum_get_options(lconf, c"{\"".as_ptr(), c"\"}".as_ptr(), c"\",\"".as_ptr());

            /* boot_val */
            *values.add(12) = pstrdup(config_enum_lookup_by_value(conf, (*lconf).boot_val));

            /* reset_val */
            *values.add(13) = pstrdup(config_enum_lookup_by_value(conf, (*lconf).reset_val));
        }

        _ => {
            /*
             * should never get here, but in case we do, set 'em to NULL
             */

            /* min_val */
            *values.add(9) = null();

            /* max_val */
            *values.add(10) = null();

            /* enumvals */
            *values.add(11) = null();

            /* boot_val */
            *values.add(12) = null();

            /* reset_val */
            *values.add(13) = null();
        }
    }

    /*
     * If the setting came from a config file, set the source location. For
     * security reasons, we don't show source file/line number for
     * insufficiently-privileged users.
     */
    if (*conf).source == PGC_S_FILE
        && has_privs_of_role(GetUserId(), ROLE_PG_READ_ALL_SETTINGS as Oid)
    {
        *values.add(14) = (*conf).sourcefile;
        snprintf!(
            buffer.as_mut_ptr(),
            size_of_val(&buffer) as _,
            "%d",
            (*conf).sourceline
        );
        *values.add(15) = pstrdup(buffer.as_ptr());
    } else {
        *values.add(14) = null();
        *values.add(15) = null();
    }

    *values.add(16) = if ((*conf).status & GUC_PENDING_RESTART as c_int) != 0 {
        c"t".as_ptr()
    } else {
        c"f".as_ptr()
    };
}

/*
 * show_config_by_name - equiv to SHOW X command but implemented as
 * a function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn show_config_by_name(fcinfo: FunctionCallInfo) -> Datum {
    let varname: *mut c_char = TextDatumGetCString(PG_GETARG_DATUM(fcinfo, 0));
    let varval: *mut c_char;

    /* Get the value */
    varval = GetConfigOptionByName(varname, null_mut(), false);

    /* Convert to text */
    PointerGetDatum(cstring_to_text(varval))
}

/*
 * show_config_by_name_missing_ok - equiv to SHOW X command but implemented as
 * a function.  If X does not exist, suppress the error and just return NULL
 * if missing_ok is true.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn show_config_by_name_missing_ok(fcinfo: FunctionCallInfo) -> Datum {
    let varname: *mut c_char = TextDatumGetCString(PG_GETARG_DATUM(fcinfo, 0));
    let missing_ok: bool = PG_GETARG_BOOL(fcinfo, 1);
    let varval: *mut c_char;

    /* Get the value */
    varval = GetConfigOptionByName(varname, null_mut(), missing_ok);

    /* return NULL if no such variable */
    if varval.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    /* Convert to text */
    PointerGetDatum(cstring_to_text(varval))
}

/*
 * show_all_settings - equiv to SHOW ALL command but implemented as
 * a Table Function.
 */
/* #define NUM_PG_SETTINGS_ATTS	17 */
const NUM_PG_SETTINGS_ATTS: c_int = 17;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn show_all_settings(fcinfo: FunctionCallInfo) -> Datum {
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    let guc_vars: *mut *mut config_generic;
    let mut num_vars: c_int = 0;
    let attinmeta: *mut AttInMetadata;

    /*
     * get_guc_variables() returns an array of pointers to the live GUC
     * entries, including placeholder entries.  Loading a module while the
     * scan is in progress can replace and free the placeholder entries of
     * that module's prefix, so a value-per-call SRF holding this array across
     * calls would read freed memory. So we use the materialize mode to build
     * the whole result in one call.
     */
    InitMaterializedSRF(fcinfo, 0);

    /* metadata needed to produce tuples from raw C strings */
    attinmeta = TupleDescGetAttInMetadata((*rsinfo).setDesc);

    /* collect the variables, in sorted order */
    guc_vars = get_guc_variables(&raw mut num_vars);

    /*
     * The memory used to build each row is not freed until this SRF's context
     * is torn down. That is bounded by the number of GUCs, so resetting a
     * context per row is not worth the complication.
     */
    let mut i: c_int = 0;
    while i < num_vars {
        let conf: *mut config_generic = *guc_vars.offset(i as isize);
        let mut values: [*mut c_char; NUM_PG_SETTINGS_ATTS as usize] =
            [null_mut(); NUM_PG_SETTINGS_ATTS as usize];
        let tuple: HeapTuple;

        /* skip if marked NO_SHOW_ALL or if not visible to current user */
        if ((*conf).flags & GUC_NO_SHOW_ALL as c_int) != 0 || !ConfigOptionIsVisible(conf) {
            i += 1;
            continue;
        }

        /* extract values for the current variable */
        GetConfigOptionValues(conf, values.as_mut_ptr() as *mut *const c_char);

        /* build a tuple and store it */
        tuple = BuildTupleFromCStrings(attinmeta, values.as_mut_ptr());
        tuplestore_puttuple((*rsinfo).setResult, tuple);
        i += 1;
    }

    0 as Datum
}

/*
 * show_all_file_settings
 *
 * Returns a table of all parameter settings in all configuration files
 * which includes the config file pathname, the line number, a sequence number
 * indicating the order in which the settings were encountered, the parameter
 * name and value, a bool showing if the value could be applied, and possibly
 * an associated error message.  (For problems such as syntax errors, the
 * parameter name/value might be NULL.)
 *
 * Note: no filtering is done here, instead we depend on the GRANT system
 * to prevent unprivileged users from accessing this function or the view
 * built on top of it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn show_all_file_settings(fcinfo: FunctionCallInfo) -> Datum {
    /* #define NUM_PG_FILE_SETTINGS_ATTS 7 */
    const NUM_PG_FILE_SETTINGS_ATTS: usize = 7;
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    let mut conf: *mut ConfigVariable;

    /* Scan the config files using current context as workspace */
    conf = ProcessConfigFileInternal(PGC_SIGHUP, false, DEBUG3 as c_int);

    /* Build a tuplestore to return our results in */
    InitMaterializedSRF(fcinfo, 0);

    /* Process the results and create a tuplestore */
    let mut seqno: c_int = 1;
    while !conf.is_null() {
        let mut values: [Datum; NUM_PG_FILE_SETTINGS_ATTS] = [0; NUM_PG_FILE_SETTINGS_ATTS];
        let mut nulls: [bool; NUM_PG_FILE_SETTINGS_ATTS] = [false; NUM_PG_FILE_SETTINGS_ATTS];

        memset(
            values.as_mut_ptr() as *mut c_void,
            0,
            size_of_val(&values) as _,
        );
        memset(
            nulls.as_mut_ptr() as *mut c_void,
            0,
            size_of_val(&nulls) as _,
        );

        /* sourcefile */
        if !(*conf).filename.is_null() {
            values[0] = PointerGetDatum(cstring_to_text((*conf).filename));
        } else {
            nulls[0] = true;
        }

        /* sourceline (not meaningful if no sourcefile) */
        if !(*conf).filename.is_null() {
            values[1] = Int32GetDatum((*conf).sourceline);
        } else {
            nulls[1] = true;
        }

        /* seqno */
        values[2] = Int32GetDatum(seqno);

        /* name */
        if !(*conf).name.is_null() {
            values[3] = PointerGetDatum(cstring_to_text((*conf).name));
        } else {
            nulls[3] = true;
        }

        /* setting */
        if !(*conf).value.is_null() {
            values[4] = PointerGetDatum(cstring_to_text((*conf).value));
        } else {
            nulls[4] = true;
        }

        /* applied */
        values[5] = BoolGetDatum((*conf).applied);

        /* error */
        if !(*conf).errmsg.is_null() {
            values[6] = PointerGetDatum(cstring_to_text((*conf).errmsg));
        } else {
            nulls[6] = true;
        }

        /* shove row into tuplestore */
        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            values.as_mut_ptr(),
            nulls.as_mut_ptr(),
        );
        conf = (*conf).next;
        seqno += 1;
    }

    0 as Datum
}
