/*-------------------------------------------------------------------------
 *
 * pl_comp.c		- Compiler part of the PL/pgSQL
 *			  procedural language
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/pl/plpgsql/src/pl_comp.c
 *
 * Ported from pl_comp.c.
 *
 * Port notes.
 *
 * The module's global variables that the C defines here are defined here,
 * with their C names, so that the module's remaining C files (pl_exec.c,
 * pl_funcs.c, pl_gram.c) and its Rust reach them as before; exports.txt
 * does not list them, so they are hidden from the server as
 * -fvisibility=hidden hides the C's.  The two the C declares static are
 * private statics.  The block at the end checks each exported one against
 * plpgsql.h's declaration.
 *
 * exception_label_map[] is the C's initialiser list of plerrcodes.h, which
 * generate-plerrcodes.pl also writes as Rust (plerrcodes.rs in the build
 * directory: port/DECISIONS.md, decision 7), followed by the C's own
 * terminating entry.  It is a `static const` table holding pointers, so a
 * StaticConst (port/RULES.md, section 12).
 *
 * The private struct compile_error_callback_arg, and ExceptionLabelMap,
 * are the C's, with compile-time size and offset checks taken from the C
 * compiler at the end of the file.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::size_of;
use core::ptr::{null, null_mut};

use pg_sys::libc::{strcmp, strlen, strspn};
use pg_sys::*;

use crate::plpgsql::*;
use crate::plpgsql::{elog, ereport, errcontext, pg_check_decl};

pg_check_decl!(plpgsql_compile(_, _));
pg_check_decl!(plpgsql_compile_inline(_));
pg_check_decl!(plpgsql_parser_setup(_, _));
pg_check_decl!(plpgsql_parse_word(_, _, _, _, _));
pg_check_decl!(plpgsql_parse_dblword(_, _, _, _));
pg_check_decl!(plpgsql_parse_tripword(_, _, _, _, _));
pg_check_decl!(plpgsql_parse_wordtype(_));
pg_check_decl!(plpgsql_parse_cwordtype(_));
pg_check_decl!(plpgsql_parse_wordrowtype(_));
pg_check_decl!(plpgsql_parse_cwordrowtype(_));
pg_check_decl!(plpgsql_build_datatype(_, _, _, _));
pg_check_decl!(plpgsql_build_datatype_arrayof(_));
pg_check_decl!(plpgsql_build_variable(_, _, _, _));
pg_check_decl!(plpgsql_build_record(_, _, _, _, _));
pg_check_decl!(plpgsql_build_recfield(_, _));
pg_check_decl!(plpgsql_recognize_err_condition(_, _));
pg_check_decl!(plpgsql_parse_err_condition(_));
pg_check_decl!(plpgsql_adddatum(_));
pg_check_decl!(plpgsql_add_initdatums(_));

/* ----------
 * Our own local and global variables
 * ----------
 */
static mut datums_alloc: c_int = 0; /* no initializer in the C */
#[unsafe(no_mangle)]
pub static mut plpgsql_nDatums: c_int = 0; /* no initializer in the C */
#[unsafe(no_mangle)]
pub static mut plpgsql_Datums: *mut *mut PLpgSQL_datum = null_mut(); /* no initializer in the C */
static mut datums_last: c_int = 0; /* no initializer in the C */

#[unsafe(no_mangle)]
pub static mut plpgsql_error_funcname: *mut c_char = null_mut(); /* no initializer in the C */
#[unsafe(no_mangle)]
pub static mut plpgsql_DumpExecTree: bool = false;
#[unsafe(no_mangle)]
pub static mut plpgsql_check_syntax: bool = false;

#[unsafe(no_mangle)]
pub static mut plpgsql_curr_compile: *mut PLpgSQL_function = null_mut(); /* no initializer in the C */

/* A context appropriate for short-term allocs during compilation */
#[unsafe(no_mangle)]
pub static mut plpgsql_compile_tmp_cxt: MemoryContext = null_mut(); /* no initializer in the C */

/* ----------
 * Lookup table for EXCEPTION condition names
 * ----------
 */
#[repr(C)]
struct ExceptionLabelMap {
    label: *const c_char,
    sqlerrstate: c_int,
}

/* #include "plerrcodes.h" */
pg_sys::include_from_build_dir!("src/pl/plpgsql/src/plerrcodes.rs");

/* Each entry of plerrcodes.h, `{ "<condition name>", <errcode macro> },` */
macro_rules! PLERRCODE {
    ($label:literal, $sqlerrstate:expr) => {
        ExceptionLabelMap {
            label: $label.as_ptr(),
            sqlerrstate: $sqlerrstate,
        }
    };
}

static exception_label_map: StaticConst<[ExceptionLabelMap; PLERRCODES_NUM_ENTRIES + 1]> =
    StaticConst(plerrcodes!(
        PLERRCODE;
        ExceptionLabelMap {
            label: null(),
            sqlerrstate: 0,
        }
    ));

/*
 * exception_label_map[i], for the loops below, which stop at the C's
 * terminating entry.
 */
#[inline(always)]
unsafe fn exception_label_map_at(i: c_int) -> *const ExceptionLabelMap {
    (&raw const exception_label_map.0)
        .cast::<ExceptionLabelMap>()
        .offset(i as isize)
}

/* ----------
 * plpgsql_compile		Make an execution tree for a PL/pgSQL function.
 *
 * If forValidator is true, we're only compiling for validation purposes,
 * and so some checks are skipped.
 *
 * Note: it's important for this to fall through quickly if the function
 * has already been compiled.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_compile(
    fcinfo: FunctionCallInfo,
    forValidator: bool,
) -> *mut PLpgSQL_function {
    let function: *mut PLpgSQL_function;

    /*
     * funccache.c manages re-use of existing PLpgSQL_function caches.
     *
     * In PL/pgSQL we use fn_extra directly as the pointer to the long-lived
     * function cache entry; we have no need for any query-lifespan cache.
     * Also, we don't need to make the cache key depend on composite result
     * type (at least for now).
     */
    function = cached_function_compile(
        fcinfo,
        (*(*fcinfo).flinfo).fn_extra as *mut CachedFunction,
        Some(plpgsql_compile_callback),
        Some(plpgsql_delete_callback),
        size_of::<PLpgSQL_function>(),
        false,
        forValidator,
    ) as *mut PLpgSQL_function;

    /*
     * Save pointer in FmgrInfo to avoid search on subsequent calls
     */
    (*(*fcinfo).flinfo).fn_extra = function as *mut c_void;

    /*
     * Finally return the compiled function
     */
    return function;
}

#[repr(C)]
struct compile_error_callback_arg {
    proc_source: *const c_char,
    yyscanner: yyscan_t,
}

/*
 * This is the slow part of plpgsql_compile().
 *
 * The passed-in "cfunc" struct is expected to be zeroes, except
 * for the CachedFunction fields, which we don't touch here.
 *
 * While compiling a function, the CurrentMemoryContext is the
 * per-function memory context of the function we are compiling. That
 * means a palloc() will allocate storage with the same lifetime as
 * the function itself.
 *
 * Because palloc()'d storage will not be immediately freed, temporary
 * allocations should either be performed in a short-lived memory
 * context or explicitly pfree'd. Since not all backend functions are
 * careful about pfree'ing their allocations, it is also wise to
 * switch into a short-term context before calling into the
 * backend. An appropriate context for performing short-term
 * allocations is the plpgsql_compile_tmp_cxt.
 *
 * NB: this code is not re-entrant.  We assume that nothing we do here could
 * result in the invocation of another plpgsql function.
 */
unsafe extern "C" fn plpgsql_compile_callback(
    fcinfo: FunctionCallInfo,
    procTup: HeapTuple,
    hashkey: *const CachedFunctionHashKey,
    cfunc: *mut CachedFunction,
    forValidator: bool,
) {
    pg_func!(plpgsql_compile_callback);
    let function: *mut PLpgSQL_function = cfunc as *mut PLpgSQL_function;
    let procStruct: Form_pg_proc = GETSTRUCT(procTup) as Form_pg_proc;
    let is_dml_trigger: bool = CALLED_AS_TRIGGER(fcinfo);
    let is_event_trigger: bool = CALLED_AS_EVENT_TRIGGER(fcinfo);
    let scanner: yyscan_t;
    let prosrcdatum: Datum;
    let proc_source: *mut c_char;
    let proc_signature: *mut c_char;
    let typeTup: HeapTuple;
    let typeStruct: Form_pg_type;
    let mut var: *mut PLpgSQL_variable;
    let mut rec: *mut PLpgSQL_rec;
    let mut i: c_int;
    let mut cbarg: compile_error_callback_arg = compile_error_callback_arg {
        proc_source: null(),
        yyscanner: null_mut(),
    }; /* uninitialized in the C */
    let mut plerrcontext: ErrorContextCallback = ErrorContextCallback {
        previous: null_mut(),
        callback: None,
        arg: null_mut(),
    }; /* uninitialized in the C */
    let parse_rc: c_int;
    let mut rettypeid: Oid;
    let numargs: c_int;
    let mut num_in_args: c_int = 0;
    let mut num_out_args: c_int = 0;
    let mut argtypes: *mut Oid = null_mut(); /* uninitialized in the C */
    let mut argnames: *mut *mut c_char = null_mut(); /* uninitialized in the C */
    let mut argmodes: *mut c_char = null_mut(); /* uninitialized in the C */
    let mut in_arg_varnos: *mut c_int = null_mut();
    let out_arg_variables: *mut *mut PLpgSQL_variable;
    let func_cxt: MemoryContext;

    let _ = hashkey;

    /*
     * Setup the scanner input and error info.
     */
    prosrcdatum = SysCacheGetAttrNotNull(PROCOID, procTup, Anum_pg_proc_prosrc as AttrNumber);
    proc_source = TextDatumGetCString(prosrcdatum);
    scanner = plpgsql_scanner_init(proc_source);

    plpgsql_error_funcname = pstrdup(NameStr(&raw const (*procStruct).proname));

    /*
     * Setup error traceback support for ereport()
     */
    cbarg.proc_source = if forValidator {
        proc_source
    } else {
        null_mut()
    };
    cbarg.yyscanner = scanner;
    plerrcontext.callback = Some(plpgsql_compile_error_callback);
    plerrcontext.arg = (&raw mut cbarg).cast::<c_void>();
    plerrcontext.previous = error_context_stack;
    error_context_stack = &raw mut plerrcontext;

    /*
     * Do extra syntax checks when validating the function definition. We skip
     * this when actually compiling functions for execution, for performance
     * reasons.
     */
    plpgsql_check_syntax = forValidator;
    plpgsql_curr_compile = function;

    /* format_procedure leaks memory, so run it in temp context */
    proc_signature = format_procedure((*(*fcinfo).flinfo).fn_oid);

    /*
     * All the permanent output of compilation (e.g. parse tree) is kept in a
     * per-function memory context, so it can be reclaimed easily.
     *
     * While the func_cxt needs to be long-lived, we initially make it a child
     * of the assumed-short-lived caller's context, and reparent it under
     * CacheMemoryContext only upon success.  This arrangement avoids memory
     * leakage during compilation of a faulty function.
     */
    func_cxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"PL/pgSQL function",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    plpgsql_compile_tmp_cxt = MemoryContextSwitchTo(func_cxt);

    (*function).fn_signature = pstrdup(proc_signature);
    MemoryContextSetIdentifier(func_cxt, (*function).fn_signature);
    (*function).fn_oid = (*(*fcinfo).flinfo).fn_oid;
    (*function).fn_input_collation = (*fcinfo).fncollation;
    (*function).fn_cxt = func_cxt;
    (*function).out_param_varno = -1; /* set up for no OUT param */
    (*function).resolve_option = plpgsql_variable_conflict as PLpgSQL_resolve_option;
    (*function).print_strict_params = plpgsql_print_strict_params;
    /* only promote extra warnings and errors at CREATE FUNCTION time */
    (*function).extra_warnings = if forValidator {
        plpgsql_extra_warnings
    } else {
        0
    };
    (*function).extra_errors = if forValidator {
        plpgsql_extra_errors
    } else {
        0
    };

    if is_dml_trigger {
        (*function).fn_is_trigger = PLPGSQL_DML_TRIGGER;
    } else if is_event_trigger {
        (*function).fn_is_trigger = PLPGSQL_EVENT_TRIGGER;
    } else {
        (*function).fn_is_trigger = PLPGSQL_NOT_TRIGGER;
    }

    (*function).fn_prokind = (*procStruct).prokind;

    (*function).nstatements = 0;
    (*function).requires_procedure_resowner = false;
    (*function).has_exception_block = false;

    /*
     * Initialize the compiler, particularly the namespace stack.  The
     * outermost namespace contains function parameters and other special
     * variables (such as FOUND), and is named after the function itself.
     */
    plpgsql_ns_init();
    plpgsql_ns_push(
        NameStr(&raw const (*procStruct).proname),
        PLPGSQL_LABEL_BLOCK,
    );
    plpgsql_DumpExecTree = false;
    plpgsql_start_datums();

    match (*function).fn_is_trigger {
        PLPGSQL_NOT_TRIGGER => {
            /*
             * Fetch info about the procedure's parameters. Allocations aren't
             * needed permanently, so make them in tmp cxt.
             *
             * We also need to resolve any polymorphic input or output
             * argument types.  In validation mode we won't be able to, so we
             * arbitrarily assume we are dealing with integers.
             */
            MemoryContextSwitchTo(plpgsql_compile_tmp_cxt);

            numargs = get_func_arg_info(
                procTup,
                &raw mut argtypes,
                &raw mut argnames,
                &raw mut argmodes,
            );

            cfunc_resolve_polymorphic_argtypes(
                numargs,
                argtypes,
                argmodes,
                (*(*fcinfo).flinfo).fn_expr,
                forValidator,
                plpgsql_error_funcname,
            );

            in_arg_varnos = palloc_array::<c_int>(numargs as Size);
            out_arg_variables = palloc_array::<*mut PLpgSQL_variable>(numargs as Size);

            MemoryContextSwitchTo(func_cxt);

            /*
             * Create the variables for the procedure's parameters.
             */
            i = 0;
            while i < numargs {
                let mut buf: [c_char; 32] = [0; 32]; /* uninitialized in the C */
                let argtypeid: Oid = *argtypes.offset(i as isize);
                let argmode: c_char = if !argmodes.is_null() {
                    *argmodes.offset(i as isize)
                } else {
                    PROARGMODE_IN as c_char
                };
                let argdtype: *mut PLpgSQL_type;
                let argvariable: *mut PLpgSQL_variable;
                let argitemtype: PLpgSQL_nsitem_type;

                /* Create $n name for variable */
                snprintf!(buf.as_mut_ptr(), size_of::<[c_char; 32]>(), "$%d", i + 1);

                /* Create datatype info */
                argdtype = plpgsql_build_datatype(
                    argtypeid,
                    -1,
                    (*function).fn_input_collation,
                    null_mut(),
                );

                /* Disallow pseudotype argument */
                /* (note we already replaced polymorphic types) */
                /* (build_variable would do this, but wrong message) */
                if (*argdtype).ttype == PLPGSQL_TTYPE_PSEUDO {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "PL/pgSQL functions cannot accept type %s",
                            format_type_be(argtypeid)
                        )
                    );
                }

                /*
                 * Build variable and add to datum list.  If there's a name
                 * for the argument, use that as refname, else use $n name.
                 */
                argvariable = plpgsql_build_variable(
                    if !argnames.is_null() && *(*argnames.offset(i as isize)) != 0 {
                        *argnames.offset(i as isize)
                    } else {
                        buf.as_mut_ptr()
                    },
                    0,
                    argdtype,
                    false,
                );

                if (*argvariable).dtype == PLPGSQL_DTYPE_VAR {
                    argitemtype = PLPGSQL_NSTYPE_VAR;
                } else {
                    Assert!((*argvariable).dtype == PLPGSQL_DTYPE_REC);
                    argitemtype = PLPGSQL_NSTYPE_REC;
                }

                /* Remember arguments in appropriate arrays */
                if argmode == PROARGMODE_IN as c_char
                    || argmode == PROARGMODE_INOUT as c_char
                    || argmode == PROARGMODE_VARIADIC as c_char
                {
                    *in_arg_varnos.offset(num_in_args as isize) = (*argvariable).dno;
                    num_in_args += 1;
                }
                if argmode == PROARGMODE_OUT as c_char
                    || argmode == PROARGMODE_INOUT as c_char
                    || argmode == PROARGMODE_TABLE as c_char
                {
                    *out_arg_variables.offset(num_out_args as isize) = argvariable;
                    num_out_args += 1;
                }

                /* Add to namespace under the $n name */
                add_parameter_name(argitemtype, (*argvariable).dno, buf.as_ptr());

                /* If there's a name for the argument, make an alias */
                if !argnames.is_null() && *(*argnames.offset(i as isize)) != 0 {
                    add_parameter_name(
                        argitemtype,
                        (*argvariable).dno,
                        *argnames.offset(i as isize),
                    );
                }
                i += 1;
            }

            /*
             * If there's just one OUT parameter, out_param_varno points
             * directly to it.  If there's more than one, build a row that
             * holds all of them.  Procedures return a row even for one OUT
             * parameter.
             */
            if num_out_args > 1
                || (num_out_args == 1 && (*function).fn_prokind == PROKIND_PROCEDURE as c_char)
            {
                let row: *mut PLpgSQL_row = build_row_from_vars(out_arg_variables, num_out_args);

                plpgsql_adddatum(row as *mut PLpgSQL_datum);
                (*function).out_param_varno = (*row).dno;
            } else if num_out_args == 1 {
                (*function).out_param_varno = (**out_arg_variables.offset(0)).dno;
            }

            /*
             * Check for a polymorphic returntype. If found, use the actual
             * returntype type from the caller's FuncExpr node, if we have
             * one.  (In validation mode we arbitrarily assume we are dealing
             * with integers.)
             *
             * Note: errcode is FEATURE_NOT_SUPPORTED because it should always
             * work; if it doesn't we're in some context that fails to make
             * the info available.
             */
            rettypeid = (*procStruct).prorettype;
            if IsPolymorphicType(rettypeid) {
                if forValidator {
                    if rettypeid == ANYARRAYOID as Oid || rettypeid == ANYCOMPATIBLEARRAYOID as Oid
                    {
                        rettypeid = INT4ARRAYOID as Oid;
                    } else if rettypeid == ANYRANGEOID as Oid
                        || rettypeid == ANYCOMPATIBLERANGEOID as Oid
                    {
                        rettypeid = INT4RANGEOID as Oid;
                    } else if rettypeid == ANYMULTIRANGEOID as Oid
                        || rettypeid == ANYCOMPATIBLEMULTIRANGEOID as Oid
                    {
                        rettypeid = INT4MULTIRANGEOID as Oid;
                    } else {
                        /* ANYELEMENT or ANYNONARRAY or ANYCOMPATIBLE */
                        rettypeid = INT4OID as Oid;
                    }
                    /* XXX what could we use for ANYENUM? */
                } else {
                    rettypeid = get_fn_expr_rettype((*fcinfo).flinfo);
                    if !OidIsValid(rettypeid) {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                            errmsg!(
                                "could not determine actual return type for polymorphic function \"%s\"",
                                plpgsql_error_funcname
                            )
                        );
                    }
                }
            }

            /*
             * Normal function has a defined returntype
             */
            (*function).fn_rettype = rettypeid;
            (*function).fn_retset = (*procStruct).proretset;

            /*
             * Lookup the function's return type
             */
            typeTup = SearchSysCache1(TYPEOID, ObjectIdGetDatum(rettypeid));
            if !HeapTupleIsValid(typeTup) {
                elog!(ERROR, "cache lookup failed for type %u", rettypeid);
            }
            typeStruct = GETSTRUCT(typeTup) as Form_pg_type;

            /* Disallow pseudotype result, except VOID or RECORD */
            /* (note we already replaced polymorphic types) */
            if (*typeStruct).typtype == TYPTYPE_PSEUDO as c_char {
                if rettypeid == VOIDOID as Oid || rettypeid == RECORDOID as Oid {
                    /* okay */
                } else if rettypeid == TRIGGEROID as Oid || rettypeid == EVENT_TRIGGEROID as Oid {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!("trigger functions can only be called as triggers")
                    );
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "PL/pgSQL functions cannot return type %s",
                            format_type_be(rettypeid)
                        )
                    );
                }
            }

            (*function).fn_retistuple = type_is_rowtype(rettypeid);
            (*function).fn_retisdomain = (*typeStruct).typtype == TYPTYPE_DOMAIN as c_char;
            (*function).fn_retbyval = (*typeStruct).typbyval;
            (*function).fn_rettyplen = (*typeStruct).typlen as c_int;

            /*
             * install $0 reference, but only for polymorphic return types,
             * and not when the return is specified through an output
             * parameter.
             */
            if IsPolymorphicType((*procStruct).prorettype) && num_out_args == 0 {
                let _ = plpgsql_build_variable(
                    c"$0".as_ptr(),
                    0,
                    build_datatype(typeTup, -1, (*function).fn_input_collation, null_mut()),
                    true,
                );
            }

            ReleaseSysCache(typeTup);
        }

        PLPGSQL_DML_TRIGGER => {
            /* Trigger procedure's return type is unknown yet */
            (*function).fn_rettype = InvalidOid;
            (*function).fn_retbyval = false;
            (*function).fn_retistuple = true;
            (*function).fn_retisdomain = false;
            (*function).fn_retset = false;

            /* shouldn't be any declared arguments */
            if (*procStruct).pronargs != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                    errmsg!("trigger functions cannot have declared arguments"),
                    errhint!(
                        "The arguments of the trigger can be accessed through TG_NARGS and TG_ARGV instead."
                    )
                );
            }

            /* Add the record for referencing NEW ROW */
            rec = plpgsql_build_record(c"new".as_ptr(), 0, null_mut(), RECORDOID as Oid, true);
            (*function).new_varno = (*rec).dno;

            /* Add the record for referencing OLD ROW */
            rec = plpgsql_build_record(c"old".as_ptr(), 0, null_mut(), RECORDOID as Oid, true);
            (*function).old_varno = (*rec).dno;

            /* Add the variable tg_name */
            var = plpgsql_build_variable(
                c"tg_name".as_ptr(),
                0,
                plpgsql_build_datatype(
                    NAMEOID as Oid,
                    -1,
                    (*function).fn_input_collation,
                    null_mut(),
                ),
                true,
            );
            Assert!((*var).dtype == PLPGSQL_DTYPE_VAR);
            (*var).dtype = PLPGSQL_DTYPE_PROMISE;
            (*(var as *mut PLpgSQL_var)).promise = PLPGSQL_PROMISE_TG_NAME;

            /* Add the variable tg_when */
            var = plpgsql_build_variable(
                c"tg_when".as_ptr(),
                0,
                plpgsql_build_datatype(
                    TEXTOID as Oid,
                    -1,
                    (*function).fn_input_collation,
                    null_mut(),
                ),
                true,
            );
            Assert!((*var).dtype == PLPGSQL_DTYPE_VAR);
            (*var).dtype = PLPGSQL_DTYPE_PROMISE;
            (*(var as *mut PLpgSQL_var)).promise = PLPGSQL_PROMISE_TG_WHEN;

            /* Add the variable tg_level */
            var = plpgsql_build_variable(
                c"tg_level".as_ptr(),
                0,
                plpgsql_build_datatype(
                    TEXTOID as Oid,
                    -1,
                    (*function).fn_input_collation,
                    null_mut(),
                ),
                true,
            );
            Assert!((*var).dtype == PLPGSQL_DTYPE_VAR);
            (*var).dtype = PLPGSQL_DTYPE_PROMISE;
            (*(var as *mut PLpgSQL_var)).promise = PLPGSQL_PROMISE_TG_LEVEL;

            /* Add the variable tg_op */
            var = plpgsql_build_variable(
                c"tg_op".as_ptr(),
                0,
                plpgsql_build_datatype(
                    TEXTOID as Oid,
                    -1,
                    (*function).fn_input_collation,
                    null_mut(),
                ),
                true,
            );
            Assert!((*var).dtype == PLPGSQL_DTYPE_VAR);
            (*var).dtype = PLPGSQL_DTYPE_PROMISE;
            (*(var as *mut PLpgSQL_var)).promise = PLPGSQL_PROMISE_TG_OP;

            /* Add the variable tg_relid */
            var = plpgsql_build_variable(
                c"tg_relid".as_ptr(),
                0,
                plpgsql_build_datatype(OIDOID as Oid, -1, InvalidOid, null_mut()),
                true,
            );
            Assert!((*var).dtype == PLPGSQL_DTYPE_VAR);
            (*var).dtype = PLPGSQL_DTYPE_PROMISE;
            (*(var as *mut PLpgSQL_var)).promise = PLPGSQL_PROMISE_TG_RELID;

            /* Add the variable tg_relname */
            var = plpgsql_build_variable(
                c"tg_relname".as_ptr(),
                0,
                plpgsql_build_datatype(
                    NAMEOID as Oid,
                    -1,
                    (*function).fn_input_collation,
                    null_mut(),
                ),
                true,
            );
            Assert!((*var).dtype == PLPGSQL_DTYPE_VAR);
            (*var).dtype = PLPGSQL_DTYPE_PROMISE;
            (*(var as *mut PLpgSQL_var)).promise = PLPGSQL_PROMISE_TG_TABLE_NAME;

            /* tg_table_name is now preferred to tg_relname */
            var = plpgsql_build_variable(
                c"tg_table_name".as_ptr(),
                0,
                plpgsql_build_datatype(
                    NAMEOID as Oid,
                    -1,
                    (*function).fn_input_collation,
                    null_mut(),
                ),
                true,
            );
            Assert!((*var).dtype == PLPGSQL_DTYPE_VAR);
            (*var).dtype = PLPGSQL_DTYPE_PROMISE;
            (*(var as *mut PLpgSQL_var)).promise = PLPGSQL_PROMISE_TG_TABLE_NAME;

            /* add the variable tg_table_schema */
            var = plpgsql_build_variable(
                c"tg_table_schema".as_ptr(),
                0,
                plpgsql_build_datatype(
                    NAMEOID as Oid,
                    -1,
                    (*function).fn_input_collation,
                    null_mut(),
                ),
                true,
            );
            Assert!((*var).dtype == PLPGSQL_DTYPE_VAR);
            (*var).dtype = PLPGSQL_DTYPE_PROMISE;
            (*(var as *mut PLpgSQL_var)).promise = PLPGSQL_PROMISE_TG_TABLE_SCHEMA;

            /* Add the variable tg_nargs */
            var = plpgsql_build_variable(
                c"tg_nargs".as_ptr(),
                0,
                plpgsql_build_datatype(INT4OID as Oid, -1, InvalidOid, null_mut()),
                true,
            );
            Assert!((*var).dtype == PLPGSQL_DTYPE_VAR);
            (*var).dtype = PLPGSQL_DTYPE_PROMISE;
            (*(var as *mut PLpgSQL_var)).promise = PLPGSQL_PROMISE_TG_NARGS;

            /* Add the variable tg_argv */
            var = plpgsql_build_variable(
                c"tg_argv".as_ptr(),
                0,
                plpgsql_build_datatype(
                    TEXTARRAYOID as Oid,
                    -1,
                    (*function).fn_input_collation,
                    null_mut(),
                ),
                true,
            );
            Assert!((*var).dtype == PLPGSQL_DTYPE_VAR);
            (*var).dtype = PLPGSQL_DTYPE_PROMISE;
            (*(var as *mut PLpgSQL_var)).promise = PLPGSQL_PROMISE_TG_ARGV;
        }

        PLPGSQL_EVENT_TRIGGER => {
            (*function).fn_rettype = VOIDOID as Oid;
            (*function).fn_retbyval = false;
            (*function).fn_retistuple = true;
            (*function).fn_retisdomain = false;
            (*function).fn_retset = false;

            /* shouldn't be any declared arguments */
            if (*procStruct).pronargs != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                    errmsg!("event trigger functions cannot have declared arguments")
                );
            }

            /* Add the variable tg_event */
            var = plpgsql_build_variable(
                c"tg_event".as_ptr(),
                0,
                plpgsql_build_datatype(
                    TEXTOID as Oid,
                    -1,
                    (*function).fn_input_collation,
                    null_mut(),
                ),
                true,
            );
            Assert!((*var).dtype == PLPGSQL_DTYPE_VAR);
            (*var).dtype = PLPGSQL_DTYPE_PROMISE;
            (*(var as *mut PLpgSQL_var)).promise = PLPGSQL_PROMISE_TG_EVENT;

            /* Add the variable tg_tag */
            var = plpgsql_build_variable(
                c"tg_tag".as_ptr(),
                0,
                plpgsql_build_datatype(
                    TEXTOID as Oid,
                    -1,
                    (*function).fn_input_collation,
                    null_mut(),
                ),
                true,
            );
            Assert!((*var).dtype == PLPGSQL_DTYPE_VAR);
            (*var).dtype = PLPGSQL_DTYPE_PROMISE;
            (*(var as *mut PLpgSQL_var)).promise = PLPGSQL_PROMISE_TG_TAG;
        }

        _ => {
            elog!(
                ERROR,
                "unrecognized function typecode: %d",
                (*function).fn_is_trigger as c_int
            );
        }
    }

    /* Remember if function is STABLE/IMMUTABLE */
    (*function).fn_readonly = (*procStruct).provolatile != PROVOLATILE_VOLATILE as c_char;

    /*
     * Create the magic FOUND variable.
     */
    var = plpgsql_build_variable(
        c"found".as_ptr(),
        0,
        plpgsql_build_datatype(BOOLOID as Oid, -1, InvalidOid, null_mut()),
        true,
    );
    (*function).found_varno = (*var).dno;

    /*
     * Now parse the function's text
     */
    parse_rc = plpgsql_yyparse(&raw mut (*function).action, scanner);
    if parse_rc != 0 {
        elog!(ERROR, "plpgsql parser returned %d", parse_rc);
    }

    plpgsql_scanner_finish(scanner);
    pfree(proc_source.cast::<c_void>());

    /*
     * If it has OUT parameters or returns VOID or returns a set, we allow
     * control to fall off the end without an explicit RETURN statement. The
     * easiest way to implement this is to add a RETURN statement to the end
     * of the statement list during parsing.
     */
    if num_out_args > 0 || (*function).fn_rettype == VOIDOID as Oid || (*function).fn_retset {
        add_dummy_return(function);
    }

    /*
     * Complete the function's info
     */
    (*function).fn_nargs = (*procStruct).pronargs as c_int;
    i = 0;
    while i < (*function).fn_nargs {
        /* function->fn_argvarnos[i] = in_arg_varnos[i] */
        *(&raw mut (*function).fn_argvarnos)
            .cast::<c_int>()
            .offset(i as isize) = *in_arg_varnos.offset(i as isize);
        i += 1;
    }

    plpgsql_finish_datums(function);

    if (*function).has_exception_block {
        plpgsql_mark_local_assignment_targets(function);
    }

    /* Debug dump for completed functions */
    if plpgsql_DumpExecTree {
        plpgsql_dumptree(function);
    }

    /*
     * All is well, so make the func_cxt long-lived
     */
    MemoryContextSetParent(func_cxt, CacheMemoryContext);

    /*
     * Pop the error context stack
     */
    error_context_stack = plerrcontext.previous;
    plpgsql_error_funcname = null_mut();

    plpgsql_check_syntax = false;

    MemoryContextSwitchTo(plpgsql_compile_tmp_cxt);
    plpgsql_compile_tmp_cxt = null_mut();
}

/* ----------
 * plpgsql_compile_inline	Make an execution tree for an anonymous code block.
 *
 * Note: this is generally parallel to plpgsql_compile_callback(); is it worth
 * trying to merge the two?
 *
 * Note: we assume the block will be thrown away so there is no need to build
 * persistent data structures.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_compile_inline(proc_source: *mut c_char) -> *mut PLpgSQL_function {
    pg_func!(plpgsql_compile_inline);
    let scanner: yyscan_t;
    let func_name: *mut c_char = c"inline_code_block".as_ptr().cast_mut();
    let function: *mut PLpgSQL_function;
    let mut cbarg: compile_error_callback_arg = compile_error_callback_arg {
        proc_source: null(),
        yyscanner: null_mut(),
    }; /* uninitialized in the C */
    let mut plerrcontext: ErrorContextCallback = ErrorContextCallback {
        previous: null_mut(),
        callback: None,
        arg: null_mut(),
    }; /* uninitialized in the C */
    let var: *mut PLpgSQL_variable;
    let parse_rc: c_int;
    let func_cxt: MemoryContext;

    /*
     * Setup the scanner input and error info.
     */
    scanner = plpgsql_scanner_init(proc_source);

    plpgsql_error_funcname = func_name;

    /*
     * Setup error traceback support for ereport()
     */
    cbarg.proc_source = proc_source;
    cbarg.yyscanner = scanner;
    plerrcontext.callback = Some(plpgsql_compile_error_callback);
    plerrcontext.arg = (&raw mut cbarg).cast::<c_void>();
    plerrcontext.previous = error_context_stack;
    error_context_stack = &raw mut plerrcontext;

    /* Do extra syntax checking if check_function_bodies is on */
    plpgsql_check_syntax = check_function_bodies;

    /* Function struct does not live past current statement */
    function = palloc0_object::<PLpgSQL_function>();

    plpgsql_curr_compile = function;

    /*
     * All the rest of the compile-time storage (e.g. parse tree) is kept in
     * its own memory context, so it can be reclaimed easily.
     */
    func_cxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"PL/pgSQL inline code context",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    plpgsql_compile_tmp_cxt = MemoryContextSwitchTo(func_cxt);

    (*function).fn_signature = pstrdup(func_name);
    (*function).fn_is_trigger = PLPGSQL_NOT_TRIGGER;
    (*function).fn_input_collation = InvalidOid;
    (*function).fn_cxt = func_cxt;
    (*function).out_param_varno = -1; /* set up for no OUT param */
    (*function).resolve_option = plpgsql_variable_conflict as PLpgSQL_resolve_option;
    (*function).print_strict_params = plpgsql_print_strict_params;

    /*
     * don't do extra validation for inline code as we don't want to add spam
     * at runtime
     */
    (*function).extra_warnings = 0;
    (*function).extra_errors = 0;

    (*function).nstatements = 0;
    (*function).requires_procedure_resowner = false;
    (*function).has_exception_block = false;

    plpgsql_ns_init();
    plpgsql_ns_push(func_name, PLPGSQL_LABEL_BLOCK);
    plpgsql_DumpExecTree = false;
    plpgsql_start_datums();

    /* Set up as though in a function returning VOID */
    (*function).fn_rettype = VOIDOID as Oid;
    (*function).fn_retset = false;
    (*function).fn_retistuple = false;
    (*function).fn_retisdomain = false;
    (*function).fn_prokind = PROKIND_FUNCTION as c_char;
    /* a bit of hardwired knowledge about type VOID here */
    (*function).fn_retbyval = true;
    (*function).fn_rettyplen = size_of::<int32>() as c_int;

    /*
     * Remember if function is STABLE/IMMUTABLE.  XXX would it be better to
     * set this true inside a read-only transaction?  Not clear.
     */
    (*function).fn_readonly = false;

    /*
     * Create the magic FOUND variable.
     */
    var = plpgsql_build_variable(
        c"found".as_ptr(),
        0,
        plpgsql_build_datatype(BOOLOID as Oid, -1, InvalidOid, null_mut()),
        true,
    );
    (*function).found_varno = (*var).dno;

    /*
     * Now parse the function's text
     */
    parse_rc = plpgsql_yyparse(&raw mut (*function).action, scanner);
    if parse_rc != 0 {
        elog!(ERROR, "plpgsql parser returned %d", parse_rc);
    }

    plpgsql_scanner_finish(scanner);

    /*
     * If it returns VOID (always true at the moment), we allow control to
     * fall off the end without an explicit RETURN statement.
     */
    if (*function).fn_rettype == VOIDOID as Oid {
        add_dummy_return(function);
    }

    /*
     * Complete the function's info
     */
    (*function).fn_nargs = 0;

    plpgsql_finish_datums(function);

    if (*function).has_exception_block {
        plpgsql_mark_local_assignment_targets(function);
    }

    /* Debug dump for completed functions */
    if plpgsql_DumpExecTree {
        plpgsql_dumptree(function);
    }

    /*
     * Pop the error context stack
     */
    error_context_stack = plerrcontext.previous;
    plpgsql_error_funcname = null_mut();

    plpgsql_check_syntax = false;

    MemoryContextSwitchTo(plpgsql_compile_tmp_cxt);
    plpgsql_compile_tmp_cxt = null_mut();
    return function;
}

/*
 * error context callback to let us supply a call-stack traceback.
 * If we are validating or executing an anonymous code block, the function
 * source text is passed as an argument.
 */
unsafe extern "C" fn plpgsql_compile_error_callback(arg: *mut c_void) {
    let cbarg: *mut compile_error_callback_arg = arg as *mut compile_error_callback_arg;
    let yyscanner: yyscan_t = (*cbarg).yyscanner;

    if !(*cbarg).proc_source.is_null() {
        /*
         * Try to convert syntax error position to reference text of original
         * CREATE FUNCTION or DO command.
         */
        if function_parse_error_transpose((*cbarg).proc_source) {
            return;
        }

        /*
         * Done if a syntax error position was reported; otherwise we have to
         * fall back to a "near line N" report.
         */
    }

    if !plpgsql_error_funcname.is_null() {
        errcontext!(
            "compilation of PL/pgSQL function \"%s\" near line %d",
            plpgsql_error_funcname,
            plpgsql_latest_lineno(yyscanner)
        );
    }
}

/*
 * Add a name for a function parameter to the function's namespace
 */
unsafe fn add_parameter_name(itemtype: PLpgSQL_nsitem_type, itemno: c_int, name: *const c_char) {
    pg_func!(add_parameter_name);
    /*
     * Before adding the name, check for duplicates.  We need this even though
     * functioncmds.c has a similar check, because that code explicitly
     * doesn't complain about conflicting IN and OUT parameter names.  In
     * plpgsql, such names are in the same namespace, so there is no way to
     * disambiguate.
     */
    if !plpgsql_ns_lookup(plpgsql_ns_top(), true, name, null(), null(), null_mut()).is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
            errmsg!("parameter name \"%s\" used more than once", name)
        );
    }

    /* OK, add the name */
    plpgsql_ns_additem(itemtype, itemno, name);
}

/*
 * Add a dummy RETURN statement to the given function's body
 */
unsafe fn add_dummy_return(function: *mut PLpgSQL_function) {
    /*
     * If the outer block has an EXCEPTION clause, we need to make a new outer
     * block, since the added RETURN shouldn't act like it is inside the
     * EXCEPTION clause.  Likewise, if it has a label, wrap it in a new outer
     * block so that EXIT doesn't skip the RETURN.
     */
    if !(*(*function).action).exceptions.is_null() || !(*(*function).action).label.is_null() {
        let new: *mut PLpgSQL_stmt_block;

        new = palloc0_object::<PLpgSQL_stmt_block>();
        (*new).cmd_type = PLPGSQL_STMT_BLOCK;
        (*function).nstatements = (*function).nstatements.wrapping_add(1);
        (*new).stmtid = (*function).nstatements;
        (*new).body = list_make1((*function).action);

        (*function).action = new;
    }
    if (*(*function).action).body.is_null()
        || (*(*llast((*(*function).action).body) as *mut PLpgSQL_stmt)).cmd_type
            != PLPGSQL_STMT_RETURN
    {
        let new: *mut PLpgSQL_stmt_return;

        new = palloc0_object::<PLpgSQL_stmt_return>();
        (*new).cmd_type = PLPGSQL_STMT_RETURN;
        (*function).nstatements = (*function).nstatements.wrapping_add(1);
        (*new).stmtid = (*function).nstatements;
        (*new).expr = null_mut();
        (*new).retvarno = (*function).out_param_varno;

        (*(*function).action).body = lappend((*(*function).action).body, new.cast::<c_void>());
    }
}

/*
 * plpgsql_parser_setup		set up parser hooks for dynamic parameters
 *
 * Note: this routine, and the hook functions it prepares for, are logically
 * part of plpgsql parsing.  But they actually run during function execution,
 * when we are ready to evaluate a SQL query or expression that has not
 * previously been parsed and planned.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_parser_setup(pstate: *mut ParseState, expr: *mut PLpgSQL_expr) {
    (*pstate).p_pre_columnref_hook = Some(plpgsql_pre_column_ref);
    (*pstate).p_post_columnref_hook = Some(plpgsql_post_column_ref);
    (*pstate).p_paramref_hook = Some(plpgsql_param_ref);
    /* no need to use p_coerce_param_hook */
    (*pstate).p_ref_hook_state = expr.cast::<c_void>();
}

/*
 * plpgsql_pre_column_ref		parser callback before parsing a ColumnRef
 */
unsafe extern "C" fn plpgsql_pre_column_ref(
    pstate: *mut ParseState,
    cref: *mut ColumnRef,
) -> *mut Node {
    let expr: *mut PLpgSQL_expr = (*pstate).p_ref_hook_state as *mut PLpgSQL_expr;

    if (*(*expr).func).resolve_option == PLPGSQL_RESOLVE_VARIABLE {
        return resolve_column_ref(pstate, expr, cref, false);
    } else {
        return null_mut();
    }
}

/*
 * plpgsql_post_column_ref		parser callback after parsing a ColumnRef
 */
unsafe extern "C" fn plpgsql_post_column_ref(
    pstate: *mut ParseState,
    cref: *mut ColumnRef,
    var: *mut Node,
) -> *mut Node {
    pg_func!(plpgsql_post_column_ref);
    let expr: *mut PLpgSQL_expr = (*pstate).p_ref_hook_state as *mut PLpgSQL_expr;
    let myvar: *mut Node;

    if (*(*expr).func).resolve_option == PLPGSQL_RESOLVE_VARIABLE {
        return null_mut(); /* we already found there's no match */
    }

    if (*(*expr).func).resolve_option == PLPGSQL_RESOLVE_COLUMN && !var.is_null() {
        return null_mut(); /* there's a table column, prefer that */
    }

    /*
     * If we find a record/row variable but can't match a field name, throw
     * error if there was no core resolution for the ColumnRef either.  In
     * that situation, the reference is inevitably going to fail, and
     * complaining about the record/row variable is likely to be more on-point
     * than the core parser's error message.  (It's too bad we don't have
     * access to transformColumnRef's internal crerr state here, as in case of
     * a conflict with a table name this could still be less than the most
     * helpful error message possible.)
     */
    myvar = resolve_column_ref(pstate, expr, cref, var.is_null());

    if !myvar.is_null() && !var.is_null() {
        /*
         * We could leave it to the core parser to throw this error, but we
         * can add a more useful detail message than the core could.
         */
        ereport!(
            ERROR,
            errcode(ERRCODE_AMBIGUOUS_COLUMN),
            errmsg!(
                "column reference \"%s\" is ambiguous",
                NameListToString((*cref).fields)
            ),
            errdetail!("It could refer to either a PL/pgSQL variable or a table column."),
            parser_errposition(pstate, (*cref).location)
        );
    }

    return myvar;
}

/*
 * plpgsql_param_ref		parser callback for ParamRefs ($n symbols)
 */
unsafe extern "C" fn plpgsql_param_ref(pstate: *mut ParseState, pref: *mut ParamRef) -> *mut Node {
    let expr: *mut PLpgSQL_expr = (*pstate).p_ref_hook_state as *mut PLpgSQL_expr;
    let mut pname: [c_char; 32] = [0; 32]; /* uninitialized in the C */
    let nse: *mut PLpgSQL_nsitem;

    snprintf!(
        pname.as_mut_ptr(),
        size_of::<[c_char; 32]>(),
        "$%d",
        (*pref).number
    );

    nse = plpgsql_ns_lookup(
        (*expr).ns,
        false,
        pname.as_ptr(),
        null(),
        null(),
        null_mut(),
    );

    if nse.is_null() {
        return null_mut(); /* name not known to plpgsql */
    }

    return make_datum_param(expr, (*nse).itemno, (*pref).location);
}

/*
 * resolve_column_ref		attempt to resolve a ColumnRef as a plpgsql var
 *
 * Returns the translated node structure, or NULL if name not found
 *
 * error_if_no_field tells whether to throw error or quietly return NULL if
 * we are able to match a record/row name but don't find a field name match.
 */
unsafe fn resolve_column_ref(
    pstate: *mut ParseState,
    expr: *mut PLpgSQL_expr,
    cref: *mut ColumnRef,
    error_if_no_field: bool,
) -> *mut Node {
    pg_func!(resolve_column_ref);
    let estate: *mut PLpgSQL_execstate;
    let nse: *mut PLpgSQL_nsitem;
    let name1: *const c_char;
    let mut name2: *const c_char = null();
    let mut name3: *const c_char = null();
    let mut colname: *const c_char = null();
    let mut nnames: c_int = 0; /* uninitialized in the C */
    let mut nnames_scalar: c_int = 0;
    let mut nnames_wholerow: c_int = 0;
    let mut nnames_field: c_int = 0;

    /*
     * We use the function's current estate to resolve parameter data types.
     * This is really pretty bogus because there is no provision for updating
     * plans when those types change ...
     */
    estate = (*(*expr).func).cur_estate;

    /*----------
     * The allowed syntaxes are:
     *
     * A		Scalar variable reference, or whole-row record reference.
     * A.B		Qualified scalar or whole-row reference, or field reference.
     * A.B.C	Qualified record field reference.
     * A.*		Whole-row record reference.
     * A.B.*	Qualified whole-row record reference.
     *----------
     */
    match list_length((*cref).fields) {
        1 => {
            let field1: *mut Node = *linitial((*cref).fields) as *mut Node;

            name1 = strVal(field1);
            nnames_scalar = 1;
            nnames_wholerow = 1;
        }
        2 => 'case: {
            let field1: *mut Node = *linitial((*cref).fields) as *mut Node;
            let field2: *mut Node = *lsecond((*cref).fields) as *mut Node;

            name1 = strVal(field1);

            /* Whole-row reference? */
            if IsA(field2, T_A_Star) {
                /* Set name2 to prevent matches to scalar variables */
                name2 = c"*".as_ptr();
                nnames_wholerow = 1;
                break 'case;
            }

            name2 = strVal(field2);
            colname = name2;
            nnames_scalar = 2;
            nnames_wholerow = 2;
            nnames_field = 1;
        }
        3 => 'case: {
            let field1: *mut Node = *linitial((*cref).fields) as *mut Node;
            let field2: *mut Node = *lsecond((*cref).fields) as *mut Node;
            let field3: *mut Node = *lthird((*cref).fields) as *mut Node;

            name1 = strVal(field1);
            name2 = strVal(field2);

            /* Whole-row reference? */
            if IsA(field3, T_A_Star) {
                /* Set name3 to prevent matches to scalar variables */
                name3 = c"*".as_ptr();
                nnames_wholerow = 2;
                break 'case;
            }

            name3 = strVal(field3);
            colname = name3;
            nnames_field = 2;
        }
        _ => {
            /* too many names, ignore */
            return null_mut();
        }
    }

    nse = plpgsql_ns_lookup((*expr).ns, false, name1, name2, name3, &raw mut nnames);

    if nse.is_null() {
        return null_mut(); /* name not known to plpgsql */
    }

    match (*nse).itemtype {
        PLPGSQL_NSTYPE_VAR => {
            if nnames == nnames_scalar {
                return make_datum_param(expr, (*nse).itemno, (*cref).location);
            }
        }
        PLPGSQL_NSTYPE_REC => {
            if nnames == nnames_wholerow {
                return make_datum_param(expr, (*nse).itemno, (*cref).location);
            }
            if nnames == nnames_field {
                /* colname could be a field in this record */
                let rec: *mut PLpgSQL_rec =
                    *(*estate).datums.offset((*nse).itemno as isize) as *mut PLpgSQL_rec;
                let mut i: c_int;

                /* search for a datum referencing this field */
                i = (*rec).firstfield;
                while i >= 0 {
                    let fld: *mut PLpgSQL_recfield =
                        *(*estate).datums.offset(i as isize) as *mut PLpgSQL_recfield;

                    Assert!(
                        (*fld).dtype == PLPGSQL_DTYPE_RECFIELD
                            && (*fld).recparentno == (*nse).itemno
                    );
                    if strcmp((*fld).fieldname, colname) == 0 {
                        return make_datum_param(expr, i, (*cref).location);
                    }
                    i = (*fld).nextfield;
                }

                /*
                 * Ideally we'd never get here, because a RECFIELD datum
                 * should have been built at parse time for every qualified
                 * reference to a field of this record that appears in the
                 * source text.  However, plpgsql_yylex will not build such a
                 * datum unless the field name lexes as token type IDENT.
                 * Hence, if the would-be field name is a PL/pgSQL reserved
                 * word, we lose.  Assume that that's what happened and tell
                 * the user to quote it, unless the caller prefers we just
                 * return NULL.
                 */
                if error_if_no_field {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!("field name \"%s\" is a reserved key word", colname),
                        errhint!("Use double quotes to quote it."),
                        parser_errposition(pstate, (*cref).location)
                    );
                }
            }
        }
        _ => {
            elog!(
                ERROR,
                "unrecognized plpgsql itemtype: %d",
                (*nse).itemtype as c_int
            );
        }
    }

    /* Name format doesn't match the plpgsql variable type */
    return null_mut();
}

/*
 * Helper for columnref parsing: build a Param referencing a plpgsql datum,
 * and make sure that that datum is listed in the expression's paramnos.
 */
unsafe fn make_datum_param(expr: *mut PLpgSQL_expr, dno: c_int, location: c_int) -> *mut Node {
    let estate: *mut PLpgSQL_execstate;
    let datum: *mut PLpgSQL_datum;
    let param: *mut Param;
    let oldcontext: MemoryContext;

    /* see comment in resolve_column_ref */
    estate = (*(*expr).func).cur_estate;
    Assert!(dno >= 0 && dno < (*estate).ndatums);
    datum = *(*estate).datums.offset(dno as isize);

    /*
     * Bitmapset must be allocated in function's permanent memory context
     */
    oldcontext = MemoryContextSwitchTo((*(*expr).func).fn_cxt);
    (*expr).paramnos = bms_add_member((*expr).paramnos, dno);
    MemoryContextSwitchTo(oldcontext);

    param = makeNode::<Param>(T_Param);
    (*param).paramkind = PARAM_EXTERN;
    (*param).paramid = dno.wrapping_add(1);
    plpgsql_exec_get_datum_type_info(
        estate,
        datum,
        &raw mut (*param).paramtype,
        &raw mut (*param).paramtypmod,
        &raw mut (*param).paramcollid,
    );
    (*param).location = location;

    return param as *mut Node;
}

/* ----------
 * plpgsql_parse_word		The scanner calls this to postparse
 *				any single word that is not a reserved keyword.
 *
 * word1 is the downcased/dequoted identifier; it must be palloc'd in the
 * function's long-term memory context.
 *
 * yytxt is the original token text; we need this to check for quoting,
 * so that later checks for unreserved keywords work properly.
 *
 * We attempt to recognize the token as a variable only if lookup is true
 * and the plpgsql_IdentifierLookup context permits it.
 *
 * If recognized as a variable, fill in *wdatum and return true;
 * if not recognized, fill in *word and return false.
 * (Note: those two pointers actually point to members of the same union,
 * but for notational reasons we pass them separately.)
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_parse_word(
    word1: *mut c_char,
    yytxt: *const c_char,
    lookup: bool,
    wdatum: *mut PLwdatum,
    word: *mut PLword,
) -> bool {
    pg_func!(plpgsql_parse_word);
    let ns: *mut PLpgSQL_nsitem;

    /*
     * We should not lookup variables in DECLARE sections.  In SQL
     * expressions, there's no need to do so either --- lookup will happen
     * when the expression is compiled.
     */
    if lookup && plpgsql_IdentifierLookup == IDENTIFIER_LOOKUP_NORMAL {
        /*
         * Do a lookup in the current namespace stack
         */
        ns = plpgsql_ns_lookup(plpgsql_ns_top(), false, word1, null(), null(), null_mut());

        if !ns.is_null() {
            match (*ns).itemtype {
                PLPGSQL_NSTYPE_VAR | PLPGSQL_NSTYPE_REC => {
                    (*wdatum).datum = *plpgsql_Datums.offset((*ns).itemno as isize);
                    (*wdatum).ident = word1;
                    (*wdatum).quoted = *yytxt.offset(0) == b'"' as c_char;
                    (*wdatum).idents = NIL;
                    return true;
                }

                _ => {
                    /* plpgsql_ns_lookup should never return anything else */
                    elog!(
                        ERROR,
                        "unrecognized plpgsql itemtype: %d",
                        (*ns).itemtype as c_int
                    );
                }
            }
        }
    }

    /*
     * Nothing found - up to now it's a word without any special meaning for
     * us.
     */
    (*word).ident = word1;
    (*word).quoted = *yytxt.offset(0) == b'"' as c_char;
    return false;
}

/* ----------
 * plpgsql_parse_dblword		Same lookup for two words
 *					separated by a dot.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_parse_dblword(
    word1: *mut c_char,
    word2: *mut c_char,
    wdatum: *mut PLwdatum,
    cword: *mut PLcword,
) -> bool {
    let ns: *mut PLpgSQL_nsitem;
    let idents: *mut List;
    let mut nnames: c_int = 0; /* uninitialized in the C */

    idents = list_make2(makeString(word1), makeString(word2));

    /*
     * We should do nothing in DECLARE sections.  In SQL expressions, we
     * really only need to make sure that RECFIELD datums are created when
     * needed.  In all the cases handled by this function, returning a T_DATUM
     * with a two-word idents string is the right thing.
     */
    if plpgsql_IdentifierLookup != IDENTIFIER_LOOKUP_DECLARE {
        /*
         * Do a lookup in the current namespace stack
         */
        ns = plpgsql_ns_lookup(
            plpgsql_ns_top(),
            false,
            word1,
            word2,
            null(),
            &raw mut nnames,
        );
        if !ns.is_null() {
            match (*ns).itemtype {
                PLPGSQL_NSTYPE_VAR => {
                    /* Block-qualified reference to scalar variable. */
                    (*wdatum).datum = *plpgsql_Datums.offset((*ns).itemno as isize);
                    (*wdatum).ident = null_mut();
                    (*wdatum).quoted = false; /* not used */
                    (*wdatum).idents = idents;
                    return true;
                }

                PLPGSQL_NSTYPE_REC => {
                    if nnames == 1 {
                        /*
                         * First word is a record name, so second word could
                         * be a field in this record.  We build a RECFIELD
                         * datum whether it is or not --- any error will be
                         * detected later.
                         */
                        let rec: *mut PLpgSQL_rec;
                        let new: *mut PLpgSQL_recfield;

                        rec = *plpgsql_Datums.offset((*ns).itemno as isize) as *mut PLpgSQL_rec;
                        new = plpgsql_build_recfield(rec, word2);

                        (*wdatum).datum = new as *mut PLpgSQL_datum;
                    } else {
                        /* Block-qualified reference to record variable. */
                        (*wdatum).datum = *plpgsql_Datums.offset((*ns).itemno as isize);
                    }
                    (*wdatum).ident = null_mut();
                    (*wdatum).quoted = false; /* not used */
                    (*wdatum).idents = idents;
                    return true;
                }

                _ => {}
            }
        }
    }

    /* Nothing found */
    (*cword).idents = idents;
    return false;
}

/* ----------
 * plpgsql_parse_tripword		Same lookup for three words
 *					separated by dots.
 * ----------
 */
#[unsafe(no_mangle)]
#[allow(clippy::single_match)] /* the C's switch statement, kept as it is */
pub unsafe extern "C" fn plpgsql_parse_tripword(
    word1: *mut c_char,
    word2: *mut c_char,
    word3: *mut c_char,
    wdatum: *mut PLwdatum,
    cword: *mut PLcword,
) -> bool {
    let ns: *mut PLpgSQL_nsitem;
    let idents: *mut List;
    let mut nnames: c_int = 0; /* uninitialized in the C */

    /*
     * We should do nothing in DECLARE sections.  In SQL expressions, we need
     * to make sure that RECFIELD datums are created when needed, and we need
     * to be careful about how many names are reported as belonging to the
     * T_DATUM: the third word could be a sub-field reference, which we don't
     * care about here.
     */
    if plpgsql_IdentifierLookup != IDENTIFIER_LOOKUP_DECLARE {
        /*
         * Do a lookup in the current namespace stack.  Must find a record
         * reference, else ignore.
         */
        ns = plpgsql_ns_lookup(
            plpgsql_ns_top(),
            false,
            word1,
            word2,
            word3,
            &raw mut nnames,
        );
        if !ns.is_null() {
            match (*ns).itemtype {
                PLPGSQL_NSTYPE_REC => {
                    let rec: *mut PLpgSQL_rec;
                    let new: *mut PLpgSQL_recfield;

                    rec = *plpgsql_Datums.offset((*ns).itemno as isize) as *mut PLpgSQL_rec;
                    if nnames == 1 {
                        /*
                         * First word is a record name, so second word
                         * could be a field in this record (and the third,
                         * a sub-field).  We build a RECFIELD datum
                         * whether it is or not --- any error will be
                         * detected later.
                         */
                        new = plpgsql_build_recfield(rec, word2);
                        idents = list_make2(makeString(word1), makeString(word2));
                    } else {
                        /* Block-qualified reference to record variable. */
                        new = plpgsql_build_recfield(rec, word3);
                        idents =
                            list_make3(makeString(word1), makeString(word2), makeString(word3));
                    }
                    (*wdatum).datum = new as *mut PLpgSQL_datum;
                    (*wdatum).ident = null_mut();
                    (*wdatum).quoted = false; /* not used */
                    (*wdatum).idents = idents;
                    return true;
                }

                _ => {}
            }
        }
    }

    /* Nothing found */
    idents = list_make3(makeString(word1), makeString(word2), makeString(word3));
    (*cword).idents = idents;
    return false;
}

/* ----------
 * plpgsql_parse_wordtype	The scanner found word%TYPE. word should be
 *				a pre-existing variable name.
 *
 * Returns datatype struct.  Throws error if no match found for word.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_parse_wordtype(ident: *mut c_char) -> *mut PLpgSQL_type {
    pg_func!(plpgsql_parse_wordtype);
    let nse: *mut PLpgSQL_nsitem;

    /*
     * Do a lookup in the current namespace stack
     */
    nse = plpgsql_ns_lookup(plpgsql_ns_top(), false, ident, null(), null(), null_mut());

    if !nse.is_null() {
        match (*nse).itemtype {
            PLPGSQL_NSTYPE_VAR => {
                return (*(*plpgsql_Datums.offset((*nse).itemno as isize) as *mut PLpgSQL_var))
                    .datatype;
            }
            PLPGSQL_NSTYPE_REC => {
                return (*(*plpgsql_Datums.offset((*nse).itemno as isize) as *mut PLpgSQL_rec))
                    .datatype;
            }
            _ => {}
        }
    }

    /* No match, complain */
    ereport!(
        ERROR,
        errcode(ERRCODE_UNDEFINED_OBJECT),
        errmsg!("variable \"%s\" does not exist", ident)
    );
    /* return NULL; keep compiler quiet */
}

/* ----------
 * plpgsql_parse_cwordtype		Same lookup for compositeword%TYPE
 *
 * Here, we allow either a block-qualified variable name, or a reference
 * to a column of some table.  (If we must throw error, we assume that the
 * latter case was intended.)
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_parse_cwordtype(idents: *mut List) -> *mut PLpgSQL_type {
    pg_func!(plpgsql_parse_cwordtype);
    #[allow(unused_assignments)] /* every path assigns it before the return */
    let mut dtype: *mut PLpgSQL_type = null_mut();
    let nse: *mut PLpgSQL_nsitem;
    let mut nnames: c_int = 0; /* uninitialized in the C */
    let relvar: *mut RangeVar;
    let fldname: *const c_char;
    let classOid: Oid;
    let mut attrtup: HeapTuple = null_mut();
    let mut typetup: HeapTuple = null_mut();
    let attrStruct: Form_pg_attribute;
    let oldCxt: MemoryContext;

    /* Avoid memory leaks in the long-term function context */
    oldCxt = MemoryContextSwitchTo(plpgsql_compile_tmp_cxt);

    'done: {
        if list_length(idents) == 2 {
            /*
             * Do a lookup in the current namespace stack
             */
            nse = plpgsql_ns_lookup(
                plpgsql_ns_top(),
                false,
                strVal(*linitial(idents)),
                strVal(*lsecond(idents)),
                null(),
                &raw mut nnames,
            );

            if !nse.is_null() && (*nse).itemtype == PLPGSQL_NSTYPE_VAR {
                /* Block-qualified reference to scalar variable. */
                dtype = (*(*plpgsql_Datums.offset((*nse).itemno as isize) as *mut PLpgSQL_var))
                    .datatype;
                break 'done;
            } else if !nse.is_null() && (*nse).itemtype == PLPGSQL_NSTYPE_REC && nnames == 2 {
                /* Block-qualified reference to record variable. */
                dtype = (*(*plpgsql_Datums.offset((*nse).itemno as isize) as *mut PLpgSQL_rec))
                    .datatype;
                break 'done;
            }

            /*
             * First word could also be a table name
             */
            relvar = makeRangeVar(null_mut(), strVal(*linitial(idents)), -1);
            fldname = strVal(*lsecond(idents));
        } else {
            /*
             * We could check for a block-qualified reference to a field of a
             * record variable, but %TYPE is documented as applying to variables,
             * not fields of variables.  Things would get rather ambiguous if we
             * allowed either interpretation.
             */
            let rvnames: *mut List;

            Assert!(list_length(idents) > 2);
            rvnames = list_delete_last(list_copy(idents));
            relvar = makeRangeVarFromNameList(rvnames);
            fldname = strVal(*llast(idents));
        }

        /* Look up relation name.  Can't lock it - we might not have privileges. */
        classOid = RangeVarGetRelid(relvar, NoLock as LOCKMODE, false);

        /*
         * Fetch the named table field and its type
         */
        attrtup = SearchSysCacheAttName(classOid, fldname);
        if !HeapTupleIsValid(attrtup) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "column \"%s\" of relation \"%s\" does not exist",
                    fldname,
                    (*relvar).relname
                )
            );
        }
        attrStruct = GETSTRUCT(attrtup) as Form_pg_attribute;

        typetup = SearchSysCache1(TYPEOID, ObjectIdGetDatum((*attrStruct).atttypid));
        if !HeapTupleIsValid(typetup) {
            elog!(
                ERROR,
                "cache lookup failed for type %u",
                (*attrStruct).atttypid
            );
        }

        /*
         * Found that - build a compiler type struct in the caller's cxt and
         * return it.  Note that we treat the type as being found-by-OID; no
         * attempt to re-look-up the type name will happen during invalidations.
         */
        MemoryContextSwitchTo(oldCxt);
        dtype = build_datatype(
            typetup,
            (*attrStruct).atttypmod,
            (*attrStruct).attcollation,
            null_mut(),
        );
        MemoryContextSwitchTo(plpgsql_compile_tmp_cxt);
    }

    /* done: */
    if HeapTupleIsValid(attrtup) {
        ReleaseSysCache(attrtup);
    }
    if HeapTupleIsValid(typetup) {
        ReleaseSysCache(typetup);
    }

    MemoryContextSwitchTo(oldCxt);
    return dtype;
}

/* ----------
 * plpgsql_parse_wordrowtype		Scanner found word%ROWTYPE.
 *					So word must be a table name.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_parse_wordrowtype(ident: *mut c_char) -> *mut PLpgSQL_type {
    pg_func!(plpgsql_parse_wordrowtype);
    let classOid: Oid;
    let typOid: Oid;
    let typName: *mut TypeName;
    let oldCxt: MemoryContext;

    /* Avoid memory leaks in long-term function context */
    oldCxt = MemoryContextSwitchTo(plpgsql_compile_tmp_cxt);

    /*
     * Look up the relation.  Note that because relation rowtypes have the
     * same names as their relations, this could be handled as a type lookup
     * equally well; we use the relation lookup code path only because the
     * errors thrown here have traditionally referred to relations not types.
     * But we'll make a TypeName in case we have to do re-look-up of the type.
     */
    classOid = RelnameGetRelid(ident);
    if !OidIsValid(classOid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_TABLE),
            errmsg!("relation \"%s\" does not exist", ident)
        );
    }

    /* Some relkinds lack type OIDs */
    typOid = get_rel_type_id(classOid);
    if !OidIsValid(typOid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("relation \"%s\" does not have a composite type", ident)
        );
    }

    typName = makeTypeName(ident);

    MemoryContextSwitchTo(oldCxt);

    /* Build and return the row type struct */
    return plpgsql_build_datatype(typOid, -1, InvalidOid, typName);
}

/* ----------
 * plpgsql_parse_cwordrowtype		Scanner found compositeword%ROWTYPE.
 *			So word must be a namespace qualified table name.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_parse_cwordrowtype(idents: *mut List) -> *mut PLpgSQL_type {
    pg_func!(plpgsql_parse_cwordrowtype);
    let classOid: Oid;
    let typOid: Oid;
    let relvar: *mut RangeVar;
    let typName: *mut TypeName;
    let oldCxt: MemoryContext;

    /*
     * As above, this is a relation lookup but could be a type lookup if we
     * weren't being backwards-compatible about error wording.
     */

    /* Avoid memory leaks in long-term function context */
    oldCxt = MemoryContextSwitchTo(plpgsql_compile_tmp_cxt);

    /* Look up relation name.  Can't lock it - we might not have privileges. */
    relvar = makeRangeVarFromNameList(idents);
    classOid = RangeVarGetRelid(relvar, NoLock as LOCKMODE, false);

    /* Some relkinds lack type OIDs */
    typOid = get_rel_type_id(classOid);
    if !OidIsValid(typOid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "relation \"%s\" does not have a composite type",
                (*relvar).relname
            )
        );
    }

    typName = makeTypeNameFromNameList(idents);

    MemoryContextSwitchTo(oldCxt);

    /* Build and return the row type struct */
    return plpgsql_build_datatype(typOid, -1, InvalidOid, typName);
}

/*
 * plpgsql_build_variable - build a datum-array entry of a given
 * datatype
 *
 * The returned struct may be a PLpgSQL_var or PLpgSQL_rec
 * depending on the given datatype, and is allocated via
 * palloc.  The struct is automatically added to the current datum
 * array, and optionally to the current namespace.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_build_variable(
    refname: *const c_char,
    lineno: c_int,
    dtype: *mut PLpgSQL_type,
    add2namespace: bool,
) -> *mut PLpgSQL_variable {
    pg_func!(plpgsql_build_variable);
    let result: *mut PLpgSQL_variable;

    match (*dtype).ttype {
        PLPGSQL_TTYPE_SCALAR => {
            /* Ordinary scalar datatype */
            let var: *mut PLpgSQL_var;

            var = palloc0_object::<PLpgSQL_var>();
            (*var).dtype = PLPGSQL_DTYPE_VAR;
            (*var).refname = pstrdup(refname);
            (*var).lineno = lineno;
            (*var).datatype = dtype;
            /* other fields are left as 0, might be changed by caller */

            /* preset to NULL */
            (*var).value = 0 as Datum;
            (*var).isnull = true;
            (*var).freeval = false;

            plpgsql_adddatum(var as *mut PLpgSQL_datum);
            if add2namespace {
                plpgsql_ns_additem(PLPGSQL_NSTYPE_VAR, (*var).dno, refname);
            }
            result = var as *mut PLpgSQL_variable;
        }
        PLPGSQL_TTYPE_REC => {
            /* Composite type -- build a record variable */
            let rec: *mut PLpgSQL_rec;

            rec = plpgsql_build_record(refname, lineno, dtype, (*dtype).typoid, add2namespace);
            result = rec as *mut PLpgSQL_variable;
        }
        PLPGSQL_TTYPE_PSEUDO => {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "variable \"%s\" has pseudo-type %s",
                    refname,
                    format_type_be((*dtype).typoid)
                )
            );
            /* result = NULL; keep compiler quiet */
        }
        _ => {
            elog!(ERROR, "unrecognized ttype: %d", (*dtype).ttype as c_int);
            /* result = NULL; keep compiler quiet */
        }
    }

    return result;
}

/*
 * Build empty named record variable, and optionally add it to namespace
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_build_record(
    refname: *const c_char,
    lineno: c_int,
    dtype: *mut PLpgSQL_type,
    rectypeid: Oid,
    add2namespace: bool,
) -> *mut PLpgSQL_rec {
    let rec: *mut PLpgSQL_rec;

    rec = palloc0_object::<PLpgSQL_rec>();
    (*rec).dtype = PLPGSQL_DTYPE_REC;
    (*rec).refname = pstrdup(refname);
    (*rec).lineno = lineno;
    /* other fields are left as 0, might be changed by caller */
    (*rec).datatype = dtype;
    (*rec).rectypeid = rectypeid;
    (*rec).firstfield = -1;
    (*rec).erh = null_mut();
    plpgsql_adddatum(rec as *mut PLpgSQL_datum);
    if add2namespace {
        plpgsql_ns_additem(PLPGSQL_NSTYPE_REC, (*rec).dno, (*rec).refname);
    }

    return rec;
}

/*
 * Build a row-variable data structure given the component variables.
 * Include a rowtupdesc, since we will need to materialize the row result.
 */
unsafe fn build_row_from_vars(
    vars: *mut *mut PLpgSQL_variable,
    numvars: c_int,
) -> *mut PLpgSQL_row {
    pg_func!(build_row_from_vars);
    let row: *mut PLpgSQL_row;
    let mut i: c_int;

    row = palloc0_object::<PLpgSQL_row>();
    (*row).dtype = PLPGSQL_DTYPE_ROW;
    (*row).refname = c"(unnamed row)".as_ptr().cast_mut();
    (*row).lineno = -1;
    (*row).rowtupdesc = CreateTemplateTupleDesc(numvars);
    (*row).nfields = numvars;
    (*row).fieldnames = palloc_array::<*mut c_char>(numvars as Size);
    (*row).varnos = palloc_array::<c_int>(numvars as Size);

    i = 0;
    while i < numvars {
        let var: *mut PLpgSQL_variable = *vars.offset(i as isize);
        let typoid: Oid;
        let typmod: int32;
        let typcoll: Oid;

        /* Member vars of a row should never be const */
        Assert!(!(*var).isconst);

        match (*var).dtype {
            PLPGSQL_DTYPE_VAR | PLPGSQL_DTYPE_PROMISE => {
                typoid = (*(*(var as *mut PLpgSQL_var)).datatype).typoid;
                typmod = (*(*(var as *mut PLpgSQL_var)).datatype).atttypmod;
                typcoll = (*(*(var as *mut PLpgSQL_var)).datatype).collation;
            }

            PLPGSQL_DTYPE_REC => {
                /* shouldn't need to revalidate rectypeid already... */
                typoid = (*(var as *mut PLpgSQL_rec)).rectypeid;
                typmod = -1; /* don't know typmod, if it's used at all */
                typcoll = InvalidOid; /* composite types have no collation */
            }

            _ => {
                elog!(ERROR, "unrecognized dtype: %d", (*var).dtype as c_int);
                /*
                 * typoid = InvalidOid;	keep compiler quiet
                 * typmod = 0;
                 * typcoll = InvalidOid;
                 */
            }
        }

        *(*row).fieldnames.offset(i as isize) = (*var).refname;
        *(*row).varnos.offset(i as isize) = (*var).dno;

        TupleDescInitEntry(
            (*row).rowtupdesc,
            (i + 1) as AttrNumber,
            (*var).refname,
            typoid,
            typmod,
            0,
        );
        TupleDescInitEntryCollation((*row).rowtupdesc, (i + 1) as AttrNumber, typcoll);
        i += 1;
    }

    TupleDescFinalize((*row).rowtupdesc);

    return row;
}

/*
 * Build a RECFIELD datum for the named field of the specified record variable
 *
 * If there's already such a datum, just return it; we don't need duplicates.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_build_recfield(
    rec: *mut PLpgSQL_rec,
    fldname: *const c_char,
) -> *mut PLpgSQL_recfield {
    let recfield: *mut PLpgSQL_recfield;
    let mut i: c_int;

    /* search for an existing datum referencing this field */
    i = (*rec).firstfield;
    while i >= 0 {
        let fld: *mut PLpgSQL_recfield =
            *plpgsql_Datums.offset(i as isize) as *mut PLpgSQL_recfield;

        Assert!((*fld).dtype == PLPGSQL_DTYPE_RECFIELD && (*fld).recparentno == (*rec).dno);
        if strcmp((*fld).fieldname, fldname) == 0 {
            return fld;
        }
        i = (*fld).nextfield;
    }

    /* nope, so make a new one */
    recfield = palloc0_object::<PLpgSQL_recfield>();
    (*recfield).dtype = PLPGSQL_DTYPE_RECFIELD;
    (*recfield).fieldname = pstrdup(fldname);
    (*recfield).recparentno = (*rec).dno;
    (*recfield).rectupledescid = INVALID_TUPLEDESC_IDENTIFIER;

    plpgsql_adddatum(recfield as *mut PLpgSQL_datum);

    /* now we can link it into the parent's chain */
    (*recfield).nextfield = (*rec).firstfield;
    (*rec).firstfield = (*recfield).dno;

    return recfield;
}

/*
 * plpgsql_build_datatype
 *		Build PLpgSQL_type struct given type OID, typmod, collation,
 *		and type's parsed name.
 *
 * If collation is not InvalidOid then it overrides the type's default
 * collation.  But collation is ignored if the datatype is non-collatable.
 *
 * origtypname is the parsed form of what the user wrote as the type name.
 * It can be NULL if the type could not be a composite type, or if it was
 * identified by OID to begin with (e.g., it's a function argument type).
 * origtypname is in short-lived storage and must be copied if we choose
 * to incorporate it into the function's parse tree.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_build_datatype(
    typeOid: Oid,
    typmod: int32,
    collation: Oid,
    origtypname: *mut TypeName,
) -> *mut PLpgSQL_type {
    pg_func!(plpgsql_build_datatype);
    let typeTup: HeapTuple;
    let typ: *mut PLpgSQL_type;

    typeTup = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typeOid));
    if !HeapTupleIsValid(typeTup) {
        elog!(ERROR, "cache lookup failed for type %u", typeOid);
    }

    typ = build_datatype(typeTup, typmod, collation, origtypname);

    ReleaseSysCache(typeTup);

    return typ;
}

/*
 * Utility subroutine to make a PLpgSQL_type struct given a pg_type entry
 * and additional details (see comments for plpgsql_build_datatype).
 */
unsafe fn build_datatype(
    typeTup: HeapTuple,
    typmod: int32,
    collation: Oid,
    origtypname: *mut TypeName,
) -> *mut PLpgSQL_type {
    pg_func!(build_datatype);
    let typeStruct: Form_pg_type = GETSTRUCT(typeTup) as Form_pg_type;
    let typ: *mut PLpgSQL_type;

    if !(*typeStruct).typisdefined {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "type \"%s\" is only a shell",
                NameStr(&raw const (*typeStruct).typname)
            )
        );
    }

    typ = palloc_object::<PLpgSQL_type>();

    (*typ).typname = pstrdup(NameStr(&raw const (*typeStruct).typname));
    (*typ).typoid = (*typeStruct).oid;
    match (*typeStruct).typtype {
        t if t == TYPTYPE_BASE as c_char
            || t == TYPTYPE_ENUM as c_char
            || t == TYPTYPE_RANGE as c_char
            || t == TYPTYPE_MULTIRANGE as c_char =>
        {
            (*typ).ttype = PLPGSQL_TTYPE_SCALAR;
        }
        t if t == TYPTYPE_COMPOSITE as c_char => {
            (*typ).ttype = PLPGSQL_TTYPE_REC;
        }
        t if t == TYPTYPE_DOMAIN as c_char => {
            if type_is_rowtype((*typeStruct).typbasetype) {
                (*typ).ttype = PLPGSQL_TTYPE_REC;
            } else {
                (*typ).ttype = PLPGSQL_TTYPE_SCALAR;
            }
        }
        t if t == TYPTYPE_PSEUDO as c_char => {
            if (*typ).typoid == RECORDOID as Oid {
                (*typ).ttype = PLPGSQL_TTYPE_REC;
            } else {
                (*typ).ttype = PLPGSQL_TTYPE_PSEUDO;
            }
        }
        _ => {
            elog!(
                ERROR,
                "unrecognized typtype: %d",
                (*typeStruct).typtype as c_int
            );
        }
    }
    (*typ).typlen = (*typeStruct).typlen;
    (*typ).typbyval = (*typeStruct).typbyval;
    (*typ).typtype = (*typeStruct).typtype;
    (*typ).collation = (*typeStruct).typcollation;
    if OidIsValid(collation) && OidIsValid((*typ).collation) {
        (*typ).collation = collation;
    }
    /* Detect if type is true array, or domain thereof */
    /* NB: this is only used to decide whether to apply expand_array */
    if (*typeStruct).typtype == TYPTYPE_BASE as c_char {
        /*
         * This test should include what get_element_type() checks.  We also
         * disallow non-toastable array types (i.e. oidvector and int2vector).
         */
        (*typ).typisarray =
            IsTrueArrayType(typeStruct) && (*typeStruct).typstorage != TYPSTORAGE_PLAIN as c_char;
    } else if (*typeStruct).typtype == TYPTYPE_DOMAIN as c_char {
        /* we can short-circuit looking up base types if it's not varlena */
        (*typ).typisarray = (*typeStruct).typlen == -1
            && (*typeStruct).typstorage != TYPSTORAGE_PLAIN as c_char
            && OidIsValid(get_base_element_type((*typeStruct).typbasetype));
    } else {
        (*typ).typisarray = false;
    }
    (*typ).atttypmod = typmod;

    /*
     * If it's a named composite type (or domain over one), find the typcache
     * entry and record the current tupdesc ID, so we can detect changes
     * (including drops).  We don't currently support on-the-fly replacement
     * of non-composite types, else we might want to do this for them too.
     */
    if (*typ).ttype == PLPGSQL_TTYPE_REC && (*typ).typoid != RECORDOID as Oid {
        let mut typentry: *mut TypeCacheEntry;

        typentry = lookup_type_cache(
            (*typ).typoid,
            TYPECACHE_TUPDESC | TYPECACHE_DOMAIN_BASE_INFO,
        );
        if (*typentry).typtype == TYPTYPE_DOMAIN as c_char {
            typentry = lookup_type_cache((*typentry).domainBaseType, TYPECACHE_TUPDESC);
        }
        if (*typentry).tupDesc.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("type %s is not composite", format_type_be((*typ).typoid))
            );
        }

        (*typ).origtypname = copyObject(origtypname);
        (*typ).tcache = typentry;
        (*typ).tupdesc_id = (*typentry).tupDesc_identifier;
    } else {
        (*typ).origtypname = null_mut();
        (*typ).tcache = null_mut();
        (*typ).tupdesc_id = 0;
    }

    return typ;
}

/*
 * Build an array type for the element type specified as argument.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_build_datatype_arrayof(
    dtype: *mut PLpgSQL_type,
) -> *mut PLpgSQL_type {
    pg_func!(plpgsql_build_datatype_arrayof);
    let array_typeid: Oid;

    /*
     * If it's already an array type, use it as-is: Postgres doesn't do nested
     * arrays.
     */
    if (*dtype).typisarray {
        return dtype;
    }

    array_typeid = get_array_type((*dtype).typoid);
    if !OidIsValid(array_typeid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "could not find array type for data type %s",
                format_type_be((*dtype).typoid)
            )
        );
    }

    /* Note we inherit typmod and collation, if any, from the element type */
    return plpgsql_build_datatype(
        array_typeid,
        (*dtype).atttypmod,
        (*dtype).collation,
        null_mut(),
    );
}

/*
 *	plpgsql_recognize_err_condition
 *		Check condition name and translate it to SQLSTATE.
 *
 * Note: there are some cases where the same condition name has multiple
 * entries in the table.  We arbitrarily return the first match.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_recognize_err_condition(
    condname: *const c_char,
    allow_sqlstate: bool,
) -> c_int {
    pg_func!(plpgsql_recognize_err_condition);
    let mut i: c_int;

    if allow_sqlstate {
        if strlen(condname) == 5
            && strspn(condname, c"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ".as_ptr()) == 5
        {
            return MAKE_SQLSTATE(
                *condname.offset(0) as c_int,
                *condname.offset(1) as c_int,
                *condname.offset(2) as c_int,
                *condname.offset(3) as c_int,
                *condname.offset(4) as c_int,
            );
        }
    }

    i = 0;
    while !(*exception_label_map_at(i)).label.is_null() {
        if strcmp(condname, (*exception_label_map_at(i)).label) == 0 {
            return (*exception_label_map_at(i)).sqlerrstate;
        }
        i += 1;
    }

    ereport!(
        ERROR,
        errcode(ERRCODE_UNDEFINED_OBJECT),
        errmsg!("unrecognized exception condition \"%s\"", condname)
    );
    /* return 0; keep compiler quiet */
}

/*
 * plpgsql_parse_err_condition
 *		Generate PLpgSQL_condition entry(s) for an exception condition name
 *
 * This has to be able to return a list because there are some duplicate
 * names in the table of error code names.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_parse_err_condition(
    condname: *mut c_char,
) -> *mut PLpgSQL_condition {
    pg_func!(plpgsql_parse_err_condition);
    let mut i: c_int;
    let mut new: *mut PLpgSQL_condition;
    let mut prev: *mut PLpgSQL_condition;

    /*
     * XXX Eventually we will want to look for user-defined exception names
     * here.
     */

    if strcmp(condname, c"others".as_ptr()) == 0 {
        new = palloc_object::<PLpgSQL_condition>();
        (*new).sqlerrstate = PLPGSQL_OTHERS;
        (*new).condname = condname;
        (*new).next = null_mut();
        return new;
    }

    prev = null_mut();
    i = 0;
    while !(*exception_label_map_at(i)).label.is_null() {
        if strcmp(condname, (*exception_label_map_at(i)).label) == 0 {
            new = palloc_object::<PLpgSQL_condition>();
            (*new).sqlerrstate = (*exception_label_map_at(i)).sqlerrstate;
            (*new).condname = condname;
            (*new).next = prev;
            prev = new;
        }
        i += 1;
    }

    if prev.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("unrecognized exception condition \"%s\"", condname)
        );
    }

    return prev;
}

/* ----------
 * plpgsql_start_datums			Initialize datum list at compile startup.
 * ----------
 */
unsafe fn plpgsql_start_datums() {
    datums_alloc = 128;
    plpgsql_nDatums = 0;
    /* This is short-lived, so needn't allocate in function's cxt */
    plpgsql_Datums = MemoryContextAlloc(
        plpgsql_compile_tmp_cxt,
        size_of::<*mut PLpgSQL_datum>().wrapping_mul(datums_alloc as Size),
    ) as *mut *mut PLpgSQL_datum;
    /* datums_last tracks what's been seen by plpgsql_add_initdatums() */
    datums_last = 0;
}

/* ----------
 * plpgsql_adddatum			Add a variable, record or row
 *					to the compiler's datum list.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_adddatum(newdatum: *mut PLpgSQL_datum) {
    if plpgsql_nDatums == datums_alloc {
        datums_alloc = datums_alloc.wrapping_mul(2);
        plpgsql_Datums = repalloc(
            plpgsql_Datums.cast::<c_void>(),
            size_of::<*mut PLpgSQL_datum>().wrapping_mul(datums_alloc as Size),
        ) as *mut *mut PLpgSQL_datum;
    }

    (*newdatum).dno = plpgsql_nDatums;
    *plpgsql_Datums.offset(plpgsql_nDatums as isize) = newdatum;
    plpgsql_nDatums = plpgsql_nDatums.wrapping_add(1);
}

/* ----------
 * plpgsql_finish_datums	Copy completed datum info into function struct.
 * ----------
 */
unsafe fn plpgsql_finish_datums(function: *mut PLpgSQL_function) {
    let mut copiable_size: Size = 0;
    let mut i: c_int;

    (*function).ndatums = plpgsql_nDatums;
    (*function).datums = palloc_array::<*mut PLpgSQL_datum>(plpgsql_nDatums as Size);
    i = 0;
    while i < plpgsql_nDatums {
        *(*function).datums.offset(i as isize) = *plpgsql_Datums.offset(i as isize);

        /* This must agree with copy_plpgsql_datums on what is copiable */
        match (**(*function).datums.offset(i as isize)).dtype {
            PLPGSQL_DTYPE_VAR | PLPGSQL_DTYPE_PROMISE => {
                copiable_size = copiable_size.wrapping_add(MAXALIGN(size_of::<PLpgSQL_var>()));
            }
            PLPGSQL_DTYPE_REC => {
                copiable_size = copiable_size.wrapping_add(MAXALIGN(size_of::<PLpgSQL_rec>()));
            }
            _ => {}
        }
        i += 1;
    }
    (*function).copiable_size = copiable_size;
}

/* ----------
 * plpgsql_add_initdatums		Make an array of the datum numbers of
 *					all the initializable datums created since the last call
 *					to this function.
 *
 * If varnos is NULL, we just forget any datum entries created since the
 * last call.
 *
 * This is used around a DECLARE section to create a list of the datums
 * that have to be initialized at block entry.  Note that datums can also
 * be created elsewhere than DECLARE, eg by a FOR-loop, but it is then
 * the responsibility of special-purpose code to initialize them.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_add_initdatums(varnos: *mut *mut c_int) -> c_int {
    let mut i: c_int;
    let mut n: c_int = 0;

    /*
     * The set of dtypes recognized here must match what exec_stmt_block()
     * cares about (re)initializing at block entry.
     */
    i = datums_last;
    while i < plpgsql_nDatums {
        match (**plpgsql_Datums.offset(i as isize)).dtype {
            PLPGSQL_DTYPE_VAR | PLPGSQL_DTYPE_REC => {
                n += 1;
            }

            _ => {}
        }
        i += 1;
    }

    if !varnos.is_null() {
        if n > 0 {
            *varnos = palloc_array::<c_int>(n as Size);

            n = 0;
            i = datums_last;
            while i < plpgsql_nDatums {
                match (**plpgsql_Datums.offset(i as isize)).dtype {
                    PLPGSQL_DTYPE_VAR | PLPGSQL_DTYPE_REC => {
                        *(*varnos).offset(n as isize) = (**plpgsql_Datums.offset(i as isize)).dno;
                        n += 1;
                    }

                    _ => {}
                }
                i += 1;
            }
        } else {
            *varnos = null_mut();
        }
    }

    datums_last = plpgsql_nDatums;
    return n;
}

/*
 * Each exported variable against plpgsql.h's declaration.
 */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut bool; 2] = [
            &raw mut crate::plpgsql::plpgsql_check_syntax,
            &raw mut plpgsql_check_syntax,
        ];
        let _: [*mut bool; 2] = [
            &raw mut crate::plpgsql::plpgsql_DumpExecTree,
            &raw mut plpgsql_DumpExecTree,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut crate::plpgsql::plpgsql_nDatums,
            &raw mut plpgsql_nDatums,
        ];
        let _: [*mut *mut *mut PLpgSQL_datum; 2] = [
            &raw mut crate::plpgsql::plpgsql_Datums,
            &raw mut plpgsql_Datums,
        ];
        let _: [*mut *mut c_char; 2] = [
            &raw mut crate::plpgsql::plpgsql_error_funcname,
            &raw mut plpgsql_error_funcname,
        ];
        let _: [*mut *mut PLpgSQL_function; 2] = [
            &raw mut crate::plpgsql::plpgsql_curr_compile,
            &raw mut plpgsql_curr_compile,
        ];
        let _: [*mut MemoryContext; 2] = [
            &raw mut crate::plpgsql::plpgsql_compile_tmp_cxt,
            &raw mut plpgsql_compile_tmp_cxt,
        ];
    }
};

/*
 * The layouts of the private structs, as the C compiler gives them
 * (sizeof and offsetof in a C program compiled against 19.0's headers,
 * arm64 and x86-64 alike: two 8-byte members, or a pointer and an int).
 */
const _: () = assert!(size_of::<compile_error_callback_arg>() == 16);
const _: () = assert!(core::mem::offset_of!(compile_error_callback_arg, proc_source) == 0);
const _: () = assert!(core::mem::offset_of!(compile_error_callback_arg, yyscanner) == 8);
const _: () = assert!(size_of::<ExceptionLabelMap>() == 16);
const _: () = assert!(core::mem::offset_of!(ExceptionLabelMap, label) == 0);
const _: () = assert!(core::mem::offset_of!(ExceptionLabelMap, sqlerrstate) == 8);
