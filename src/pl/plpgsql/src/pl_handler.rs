/*-------------------------------------------------------------------------
 *
 * pl_handler.c		- Handler for the PL/pgSQL
 *			  procedural language
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/pl/plpgsql/src/pl_handler.c
 *
 * Ported from pl_handler.c.
 *
 * Port notes.
 *
 * The module's global variables that the C defines here are defined here,
 * with their C names, so that the module's remaining C files (pl_comp.c,
 * pl_exec.c, pl_gram.c) reach them as before; exports.txt does not list
 * them, so they are hidden from the server as -fvisibility=hidden hides
 * the C's.  The two the C declares static are private statics.  The block
 * at the end checks each exported one against plpgsql.h's declaration.
 *
 * The function-local `static bool inited` of _PG_init() is a private
 * static of the function.  variable_conflict_options[] is a `static const`
 * table holding pointers, so a StaticConst (port/RULES.md, section 12).
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::*;

use crate::plpgsql::*;
use crate::plpgsql::{GUC_check_errdetail, TEXTDOMAIN, elog, ereport};

pg_sys::pg_check_decl!(_PG_init());

PG_MODULE_MAGIC_EXT!(
    .name = c"plpgsql",
    .version = PG_VERSION
);

/* Custom GUC variable */
static variable_conflict_options: StaticConst<[config_enum_entry; 4]> = StaticConst([
    config_enum_entry {
        name: c"error".as_ptr(),
        val: PLPGSQL_RESOLVE_ERROR as c_int,
        hidden: false,
    },
    config_enum_entry {
        name: c"use_variable".as_ptr(),
        val: PLPGSQL_RESOLVE_VARIABLE as c_int,
        hidden: false,
    },
    config_enum_entry {
        name: c"use_column".as_ptr(),
        val: PLPGSQL_RESOLVE_COLUMN as c_int,
        hidden: false,
    },
    config_enum_entry {
        name: core::ptr::null(),
        val: 0,
        hidden: false,
    },
]);

#[unsafe(no_mangle)]
pub static mut plpgsql_variable_conflict: c_int = PLPGSQL_RESOLVE_ERROR as c_int;

#[unsafe(no_mangle)]
pub static mut plpgsql_print_strict_params: bool = false;

#[unsafe(no_mangle)]
pub static mut plpgsql_check_asserts: bool = true;

static mut plpgsql_extra_warnings_string: *mut c_char = null_mut();
static mut plpgsql_extra_errors_string: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut plpgsql_extra_warnings: c_int = 0; /* no initializer in the C */
#[unsafe(no_mangle)]
pub static mut plpgsql_extra_errors: c_int = 0; /* no initializer in the C */

/* Hook for plugins */
#[unsafe(no_mangle)]
pub static mut plpgsql_plugin_ptr: *mut *mut PLpgSQL_plugin = null_mut();

unsafe extern "C" fn plpgsql_extra_checks_check_hook(
    newvalue: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    let rawstring: *mut c_char;
    let mut elemlist: *mut List = null_mut(); /* uninitialized in the C */
    let mut l: *mut ListCell;
    let mut extrachecks: c_int = 0;
    let myextra: *mut c_int;

    let _ = source;

    if pg_strcasecmp(*newvalue, c"all".as_ptr()) == 0 {
        extrachecks = PLPGSQL_XCHECK_ALL;
    } else if pg_strcasecmp(*newvalue, c"none".as_ptr()) == 0 {
        extrachecks = PLPGSQL_XCHECK_NONE;
    } else {
        /* Need a modifiable copy of string */
        rawstring = pstrdup(*newvalue);

        /* Parse string into list of identifiers */
        if !SplitIdentifierString(rawstring, b',' as c_char, &raw mut elemlist) {
            /* syntax error in list */
            GUC_check_errdetail!("List syntax is invalid.");
            pfree(rawstring.cast::<c_void>());
            list_free(elemlist);
            return false;
        }

        foreach!(l, elemlist, {
            let tok: *mut c_char = *lfirst(l) as *mut c_char;

            if pg_strcasecmp(tok, c"shadowed_variables".as_ptr()) == 0 {
                extrachecks |= PLPGSQL_XCHECK_SHADOWVAR;
            } else if pg_strcasecmp(tok, c"too_many_rows".as_ptr()) == 0 {
                extrachecks |= PLPGSQL_XCHECK_TOOMANYROWS;
            } else if pg_strcasecmp(tok, c"strict_multi_assignment".as_ptr()) == 0 {
                extrachecks |= PLPGSQL_XCHECK_STRICTMULTIASSIGNMENT;
            } else if pg_strcasecmp(tok, c"all".as_ptr()) == 0
                || pg_strcasecmp(tok, c"none".as_ptr()) == 0
            {
                GUC_check_errdetail!(
                    "Key word \"%s\" cannot be combined with other key words.",
                    tok
                );
                pfree(rawstring.cast::<c_void>());
                list_free(elemlist);
                return false;
            } else {
                GUC_check_errdetail!("Unrecognized key word: \"%s\".", tok);
                pfree(rawstring.cast::<c_void>());
                list_free(elemlist);
                return false;
            }
        });

        pfree(rawstring.cast::<c_void>());
        list_free(elemlist);
    }

    myextra = guc_malloc(LOG, size_of::<c_int>()) as *mut c_int;
    if myextra.is_null() {
        return false;
    }
    *myextra = extrachecks;
    *extra = myextra.cast::<c_void>();

    return true;
}

unsafe extern "C" fn plpgsql_extra_warnings_assign_hook(
    newvalue: *const c_char,
    extra: *mut c_void,
) {
    let _ = newvalue;
    plpgsql_extra_warnings = *(extra as *mut c_int);
}

unsafe extern "C" fn plpgsql_extra_errors_assign_hook(newvalue: *const c_char, extra: *mut c_void) {
    let _ = newvalue;
    plpgsql_extra_errors = *(extra as *mut c_int);
}

/*
 * _PG_init()			- library load-time initialization
 *
 * DO NOT make this static nor change its name!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _PG_init() {
    /* Be sure we do initialization only once (should be redundant now) */
    static mut inited: bool = false;

    if inited {
        return;
    }

    pg_bindtextdomain(TEXTDOMAIN.as_ptr());

    DefineCustomEnumVariable(
        c"plpgsql.variable_conflict".as_ptr(),
        /* gettext_noop */
        c"Sets handling of conflicts between PL/pgSQL variable names and table column names."
            .as_ptr(),
        core::ptr::null(),
        &raw mut plpgsql_variable_conflict,
        PLPGSQL_RESOLVE_ERROR as c_int,
        (&raw const variable_conflict_options.0).cast::<config_enum_entry>(),
        PGC_SUSET,
        0,
        None,
        None,
        None,
    );

    DefineCustomBoolVariable(
        c"plpgsql.print_strict_params".as_ptr(),
        /* gettext_noop */
        c"Print information about parameters in the DETAIL part of the error messages generated on INTO ... STRICT failures."
            .as_ptr(),
        core::ptr::null(),
        &raw mut plpgsql_print_strict_params,
        false,
        PGC_USERSET,
        0,
        None,
        None,
        None,
    );

    DefineCustomBoolVariable(
        c"plpgsql.check_asserts".as_ptr(),
        /* gettext_noop */
        c"Perform checks given in ASSERT statements.".as_ptr(),
        core::ptr::null(),
        &raw mut plpgsql_check_asserts,
        true,
        PGC_USERSET,
        0,
        None,
        None,
        None,
    );

    DefineCustomStringVariable(
        c"plpgsql.extra_warnings".as_ptr(),
        /* gettext_noop */
        c"List of programming constructs that should produce a warning.".as_ptr(),
        core::ptr::null(),
        &raw mut plpgsql_extra_warnings_string,
        c"none".as_ptr(),
        PGC_USERSET,
        GUC_LIST_INPUT as c_int,
        Some(plpgsql_extra_checks_check_hook),
        Some(plpgsql_extra_warnings_assign_hook),
        None,
    );

    DefineCustomStringVariable(
        c"plpgsql.extra_errors".as_ptr(),
        /* gettext_noop */
        c"List of programming constructs that should produce an error.".as_ptr(),
        core::ptr::null(),
        &raw mut plpgsql_extra_errors_string,
        c"none".as_ptr(),
        PGC_USERSET,
        GUC_LIST_INPUT as c_int,
        Some(plpgsql_extra_checks_check_hook),
        Some(plpgsql_extra_errors_assign_hook),
        None,
    );

    MarkGUCPrefixReserved(c"plpgsql".as_ptr());

    RegisterXactCallback(Some(plpgsql_xact_cb), null_mut());
    RegisterSubXactCallback(Some(plpgsql_subxact_cb), null_mut());

    /* Set up a rendezvous point with optional instrumentation plugin */
    plpgsql_plugin_ptr =
        find_rendezvous_variable(c"PLpgSQL_plugin".as_ptr()) as *mut *mut PLpgSQL_plugin;

    inited = true;
}

/* ----------
 * plpgsql_call_handler
 *
 * The PostgreSQL function manager and trigger manager
 * call this function for execution of PL/pgSQL procedures.
 * ----------
 */
PG_FUNCTION_INFO_V1!(plpgsql_call_handler);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_call_handler(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(plpgsql_call_handler);
    let nonatomic: bool;
    let func: *mut PLpgSQL_function;
    let save_cur_estate: *mut PLpgSQL_execstate;
    let procedure_resowner: ResourceOwner;
    let mut retval: Datum = 0 as Datum; /* volatile in the C */
    let rc: c_int;

    nonatomic = !(*fcinfo).context.is_null()
        && IsA((*fcinfo).context, T_CallContext)
        && !(*castNode::<CallContext, Node>(T_CallContext, (*fcinfo).context)).atomic;

    /*
     * Connect to SPI manager
     */
    SPI_connect_ext(if nonatomic { SPI_OPT_NONATOMIC } else { 0 });

    /* Find or compile the function */
    func = plpgsql_compile(fcinfo, false);

    /* Must save and restore prior value of cur_estate */
    save_cur_estate = (*func).cur_estate;

    /* Mark the function as busy, so it can't be deleted from under us */
    (*func).cfunc.use_count = (*func).cfunc.use_count.wrapping_add(1);

    /*
     * If we'll need a procedure-lifespan resowner to execute any CALL or DO
     * statements, create it now.  Since this resowner is not tied to any
     * parent, failing to free it would result in process-lifespan leaks.
     * Therefore, be very wary of adding any code between here and the PG_TRY
     * block.
     */
    procedure_resowner = if nonatomic && (*func).requires_procedure_resowner {
        ResourceOwnerCreate(null_mut(), c"PL/pgSQL procedure resources".as_ptr())
    } else {
        null_mut()
    };

    let mut pg_try = PG_TRY(|| {
        /*
         * Determine if called as function or trigger and call appropriate
         * subhandler
         */
        if CALLED_AS_TRIGGER(fcinfo) {
            retval = PointerGetDatum(plpgsql_exec_trigger(
                func,
                (*fcinfo).context as *mut TriggerData,
            ));
        } else if CALLED_AS_EVENT_TRIGGER(fcinfo) {
            plpgsql_exec_event_trigger(func, (*fcinfo).context as *mut EventTriggerData);
            /* there's no return value in this case */
        } else {
            retval = plpgsql_exec_function(
                func,
                fcinfo,
                null_mut(),
                null_mut(),
                procedure_resowner,
                !nonatomic,
            );
        }
    });
    PG_FINALLY(&mut pg_try);
    {
        /* Decrement use-count, restore cur_estate */
        (*func).cfunc.use_count = (*func).cfunc.use_count.wrapping_sub(1);
        (*func).cur_estate = save_cur_estate;

        /* Be sure to release the procedure resowner if any */
        if !procedure_resowner.is_null() {
            ReleaseAllPlanCacheRefsInOwner(procedure_resowner);
            ResourceOwnerDelete(procedure_resowner);
        }
    }
    PG_END_TRY(pg_try);

    /*
     * Disconnect from SPI manager
     */
    rc = SPI_finish();
    if rc != SPI_OK_FINISH {
        elog!(ERROR, "SPI_finish failed: %s", SPI_result_code_string(rc));
    }

    return retval;
}

/* ----------
 * plpgsql_inline_handler
 *
 * Called by PostgreSQL to execute an anonymous code block
 * ----------
 */
PG_FUNCTION_INFO_V1!(plpgsql_inline_handler);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_inline_handler(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(plpgsql_inline_handler);
    LOCAL_FCINFO!(fake_fcinfo, 0);
    let codeblock: *mut InlineCodeBlock = castNode::<InlineCodeBlock, c_void>(
        T_InlineCodeBlock,
        DatumGetPointer(PG_GETARG_DATUM(fcinfo, 0)).cast::<c_void>(),
    );
    let func: *mut PLpgSQL_function;
    let mut flinfo: FmgrInfo = zeroed(); /* uninitialized in the C */
    let simple_eval_estate: *mut EState;
    let simple_eval_resowner: ResourceOwner;
    let mut retval: Datum = 0 as Datum; /* uninitialized in the C */
    let rc: c_int;

    /*
     * Connect to SPI manager
     */
    SPI_connect_ext(if (*codeblock).atomic {
        0
    } else {
        SPI_OPT_NONATOMIC
    });

    /* Compile the anonymous code block */
    func = plpgsql_compile_inline((*codeblock).source_text);

    /* Mark the function as busy, just pro forma */
    (*func).cfunc.use_count = (*func).cfunc.use_count.wrapping_add(1);

    /*
     * Set up a fake fcinfo with just enough info to satisfy
     * plpgsql_exec_function().  In particular note that this sets things up
     * with no arguments passed.
     */
    MemSet(fake_fcinfo, 0, SizeForFunctionCallInfo(0));
    MemSet(&raw mut flinfo, 0, size_of::<FmgrInfo>());
    (*fake_fcinfo).flinfo = &raw mut flinfo;
    /*
     * flinfo.fn_oid = ..., flinfo.fn_mcxt = ...: written through the pointer
     * just stored, by which flinfo is read from here on, rather than
     * through the local itself
     */
    (*(*fake_fcinfo).flinfo).fn_oid = InvalidOid;
    (*(*fake_fcinfo).flinfo).fn_mcxt = CurrentMemoryContext;

    /*
     * Create a private EState and resowner for simple-expression execution.
     * Notice that these are NOT tied to transaction-level resources; they
     * must survive any COMMIT/ROLLBACK the DO block executes, since we will
     * unconditionally try to clean them up below.  (Hence, be wary of adding
     * anything that could fail between here and the PG_TRY block.)  See the
     * comments for shared_simple_eval_estate.
     *
     * Because this resowner isn't tied to the calling transaction, we can
     * also use it as the "procedure" resowner for any CALL statements.  That
     * helps reduce the opportunities for failure here.
     */
    simple_eval_estate = CreateExecutorState();
    simple_eval_resowner =
        ResourceOwnerCreate(null_mut(), c"PL/pgSQL DO block simple expressions".as_ptr());

    /* And run the function */
    let mut pg_try = PG_TRY(|| {
        retval = plpgsql_exec_function(
            func,
            fake_fcinfo,
            simple_eval_estate,
            simple_eval_resowner,
            simple_eval_resowner, /* see above */
            (*codeblock).atomic,
        );
    });
    if PG_CATCH(&mut pg_try) {
        /*
         * We need to clean up what would otherwise be long-lived resources
         * accumulated by the failed DO block, principally cached plans for
         * statements (which can be flushed by plpgsql_free_function_memory),
         * execution trees for simple expressions, which are in the private
         * EState, and cached-plan refcounts held by the private resowner.
         *
         * Before releasing the private EState, we must clean up any
         * simple_econtext_stack entries pointing into it, which we can do by
         * invoking the subxact callback.  (It will be called again later if
         * some outer control level does a subtransaction abort, but no harm
         * is done.)  We cheat a bit knowing that plpgsql_subxact_cb does not
         * pay attention to its parentSubid argument.
         */
        plpgsql_subxact_cb(
            SUBXACT_EVENT_ABORT_SUB,
            GetCurrentSubTransactionId(),
            0,
            null_mut(),
        );

        /* Clean up the private EState and resowner */
        FreeExecutorState(simple_eval_estate);
        ReleaseAllPlanCacheRefsInOwner(simple_eval_resowner);
        ResourceOwnerDelete(simple_eval_resowner);

        /* Function should now have no remaining use-counts ... */
        (*func).cfunc.use_count = (*func).cfunc.use_count.wrapping_sub(1);
        Assert!((*func).cfunc.use_count == 0);

        /* ... so we can free subsidiary storage */
        plpgsql_free_function_memory(func);

        /* And propagate the error */
        PG_RE_THROW();
    }
    PG_END_TRY(pg_try);

    /* Clean up the private EState and resowner */
    FreeExecutorState(simple_eval_estate);
    ReleaseAllPlanCacheRefsInOwner(simple_eval_resowner);
    ResourceOwnerDelete(simple_eval_resowner);

    /* Function should now have no remaining use-counts ... */
    (*func).cfunc.use_count = (*func).cfunc.use_count.wrapping_sub(1);
    Assert!((*func).cfunc.use_count == 0);

    /* ... so we can free subsidiary storage */
    plpgsql_free_function_memory(func);

    /*
     * Disconnect from SPI manager
     */
    rc = SPI_finish();
    if rc != SPI_OK_FINISH {
        elog!(ERROR, "SPI_finish failed: %s", SPI_result_code_string(rc));
    }

    return retval;
}

/* ----------
 * plpgsql_validator
 *
 * This function attempts to validate a PL/pgSQL function at
 * CREATE FUNCTION time.
 * ----------
 */
PG_FUNCTION_INFO_V1!(plpgsql_validator);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_validator(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(plpgsql_validator);
    let funcoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let tuple: HeapTuple;
    let proc: Form_pg_proc;
    let functyptype: c_char;
    let numargs: c_int;
    let mut argtypes: *mut Oid = null_mut(); /* uninitialized in the C */
    let mut argnames: *mut *mut c_char = null_mut(); /* uninitialized in the C */
    let mut argmodes: *mut c_char = null_mut(); /* uninitialized in the C */
    let mut is_dml_trigger: bool = false;
    let mut is_event_trigger: bool = false;
    let mut i: c_int;

    if !CheckFunctionValidatorAccess((*(*fcinfo).flinfo).fn_oid, funcoid) {
        /* PG_RETURN_VOID() */
        return 0 as Datum;
    }

    /* Get the new function's pg_proc entry */
    tuple = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcoid));
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "cache lookup failed for function %u", funcoid);
    }
    proc = GETSTRUCT(tuple) as Form_pg_proc;

    functyptype = get_typtype((*proc).prorettype);

    /* Disallow pseudotype result */
    /* except for TRIGGER, EVTTRIGGER, RECORD, VOID, or polymorphic */
    if functyptype == TYPTYPE_PSEUDO as c_char {
        if (*proc).prorettype == TRIGGEROID as Oid {
            is_dml_trigger = true;
        } else if (*proc).prorettype == EVENT_TRIGGEROID as Oid {
            is_event_trigger = true;
        } else if (*proc).prorettype != RECORDOID as Oid
            && (*proc).prorettype != VOIDOID as Oid
            && !IsPolymorphicType((*proc).prorettype)
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "PL/pgSQL functions cannot return type %s",
                    format_type_be((*proc).prorettype)
                )
            );
        }
    }

    /* Disallow pseudotypes in arguments (either IN or OUT) */
    /* except for RECORD and polymorphic */
    numargs = get_func_arg_info(
        tuple,
        &raw mut argtypes,
        &raw mut argnames,
        &raw mut argmodes,
    );
    i = 0;
    while i < numargs {
        if get_typtype(*argtypes.offset(i as isize)) == TYPTYPE_PSEUDO as c_char {
            if *argtypes.offset(i as isize) != RECORDOID as Oid
                && !IsPolymorphicType(*argtypes.offset(i as isize))
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "PL/pgSQL functions cannot accept type %s",
                        format_type_be(*argtypes.offset(i as isize))
                    )
                );
            }
        }
        i += 1;
    }

    /* Postpone body checks if !check_function_bodies */
    if check_function_bodies {
        LOCAL_FCINFO!(fake_fcinfo, 0);
        let mut flinfo: FmgrInfo = zeroed(); /* uninitialized in the C */
        let rc: c_int;
        let mut trigdata: TriggerData = zeroed(); /* uninitialized in the C */
        let mut etrigdata: EventTriggerData = zeroed(); /* uninitialized in the C */

        /*
         * Connect to SPI manager (is this needed for compilation?)
         */
        SPI_connect();

        /*
         * Set up a fake fcinfo with just enough info to satisfy
         * plpgsql_compile().
         */
        MemSet(fake_fcinfo, 0, SizeForFunctionCallInfo(0));
        MemSet(&raw mut flinfo, 0, size_of::<FmgrInfo>());
        (*fake_fcinfo).flinfo = &raw mut flinfo;
        /* flinfo.fn_oid = ..., flinfo.fn_mcxt = ...: as above */
        (*(*fake_fcinfo).flinfo).fn_oid = funcoid;
        (*(*fake_fcinfo).flinfo).fn_mcxt = CurrentMemoryContext;
        if is_dml_trigger {
            MemSet(&raw mut trigdata, 0, size_of::<TriggerData>());
            trigdata.type_ = T_TriggerData;
            (*fake_fcinfo).context = (&raw mut trigdata).cast::<Node>();
        } else if is_event_trigger {
            MemSet(&raw mut etrigdata, 0, size_of::<EventTriggerData>());
            etrigdata.type_ = T_EventTriggerData;
            (*fake_fcinfo).context = (&raw mut etrigdata).cast::<Node>();
        }

        /* Test-compile the function */
        plpgsql_compile(fake_fcinfo, true);

        /*
         * Disconnect from SPI manager
         */
        rc = SPI_finish();
        if rc != SPI_OK_FINISH {
            elog!(ERROR, "SPI_finish failed: %s", SPI_result_code_string(rc));
        }
    }

    ReleaseSysCache(tuple);

    /* PG_RETURN_VOID() */
    return 0 as Datum;
}

/*
 * Each exported variable against plpgsql.h's declaration.
 */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [
            &raw mut crate::plpgsql::plpgsql_variable_conflict,
            &raw mut plpgsql_variable_conflict,
        ];
        let _: [*mut bool; 2] = [
            &raw mut crate::plpgsql::plpgsql_print_strict_params,
            &raw mut plpgsql_print_strict_params,
        ];
        let _: [*mut bool; 2] = [
            &raw mut crate::plpgsql::plpgsql_check_asserts,
            &raw mut plpgsql_check_asserts,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut crate::plpgsql::plpgsql_extra_warnings,
            &raw mut plpgsql_extra_warnings,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut crate::plpgsql::plpgsql_extra_errors,
            &raw mut plpgsql_extra_errors,
        ];
        let _: [*mut *mut *mut PLpgSQL_plugin; 2] = [
            &raw mut crate::plpgsql::plpgsql_plugin_ptr,
            &raw mut plpgsql_plugin_ptr,
        ];
    }
};
