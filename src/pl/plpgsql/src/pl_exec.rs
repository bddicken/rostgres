/*-------------------------------------------------------------------------
 *
 * pl_exec.c		- Executor for the PL/pgSQL
 *			  procedural language
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/pl/plpgsql/src/pl_exec.c
 *
 * Ported from pl_exec.c.
 *
 * Port notes.
 *
 * The file was ported in three parts (port/PROCESS.md, "A file in parts"):
 * part 1 (job pe1) from the top of the C file through exec_stmt_exit,
 * part 2 (job pe2) from exec_stmt_return through exec_eval_simple_expr,
 * part 3 (job pe3) from setup_param_list to the end.
 *
 * The functions plpgsql.h declares are #[unsafe(no_mangle)] extern "C",
 * each checked with pg_check_decl!; exports.txt exports only
 * plpgsql_exec_get_datum_type, as the C module does.  The static functions
 * whose address the C stores or hands out (the error callbacks, the
 * ParamListInfo hooks and the EEOP_PARAM_CALLBACK evaluation functions,
 * count_param_references as a tree walker, and exec_assign_value,
 * exec_eval_datum and exec_cast_value, which plpgsql_estate_setup gives to
 * the plugin) are private extern "C" functions; the other static functions
 * are private Rust functions, and the C's file-level statics are plain
 * static muts.
 *
 * The C's file-local macros are private functions (get_eval_mcontext,
 * eval_mcontext_alloc, eval_mcontext_alloc0) or, where they change
 * control flow, a macro (LOOP_RC_PROCESSING), which takes the C's implicit
 * arguments estate and rc explicitly.  SET_RAISE_OPTION_TEXT, defined in
 * the C just above exec_stmt_raise, is a macro there, which takes the C's
 * implicit arguments stmt_mcontext and extval explicitly.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, offset_of, size_of, zeroed};
use core::ptr::{null, null_mut};

use pg_sys::libc::{memcpy, memset, strcmp};
use pg_sys::*;

use crate::plpgsql::*;
use crate::plpgsql::{TEXTDOMAIN, elog, ereport, errcontext, pg_check_decl};

pg_check_decl!(plpgsql_exec_function(_, _, _, _, _, _));
pg_check_decl!(plpgsql_exec_trigger(_, _));
pg_check_decl!(plpgsql_exec_event_trigger(_, _));
pg_check_decl!(plpgsql_exec_get_datum_type(_, _));
pg_check_decl!(plpgsql_exec_get_datum_type_info(_, _, _, _, _));
pg_check_decl!(plpgsql_xact_cb(_, _));
pg_check_decl!(plpgsql_subxact_cb(_, _, _, _));

/*
 * All plpgsql function executions within a single transaction share the same
 * executor EState for evaluating "simple" expressions.  Each function call
 * creates its own "eval_econtext" ExprContext within this estate for
 * per-evaluation workspace.  eval_econtext is freed at normal function exit,
 * and the EState is freed at transaction end (in case of error, we assume
 * that the abort mechanisms clean it all up).  Furthermore, any exception
 * block within a function has to have its own eval_econtext separate from
 * the containing function's, so that we can clean up ExprContext callbacks
 * properly at subtransaction exit.  We maintain a stack that tracks the
 * individual econtexts so that we can clean up correctly at subxact exit.
 *
 * This arrangement is a bit tedious to maintain, but it's worth the trouble
 * so that we don't have to re-prepare simple expressions on each trip through
 * a function.  (We assume the case to optimize is many repetitions of a
 * function within a transaction.)
 *
 * However, there's no value in trying to amortize simple expression setup
 * across multiple executions of a DO block (inline code block), since there
 * can never be any.  If we use the shared EState for a DO block, the expr
 * state trees are effectively leaked till end of transaction, and that can
 * add up if the user keeps on submitting DO blocks.  Therefore, each DO block
 * has its own simple-expression EState, which is cleaned up at exit from
 * plpgsql_inline_handler().  DO blocks still use the simple_econtext_stack,
 * though, so that subxact abort cleanup does the right thing.
 *
 * (However, if a DO block executes COMMIT or ROLLBACK, then exec_stmt_commit
 * or exec_stmt_rollback will unlink it from the DO's simple-expression EState
 * and create a new shared EState that will be used thenceforth.  The original
 * EState will be cleaned up when we get back to plpgsql_inline_handler.  This
 * is a bit ugly, but it isn't worth doing better, since scenarios like this
 * can't result in indefinite accumulation of state trees.)
 */
#[repr(C)]
struct SimpleEcontextStackEntry {
    stack_econtext: *mut ExprContext,    /* a stacked econtext */
    xact_subxid: SubTransactionId,       /* ID for current subxact */
    next: *mut SimpleEcontextStackEntry, /* next stack entry up */
}

/* Layout as the C compiler gives it (19.0's headers, arm64 and x86-64). */
const _: () = assert!(size_of::<SimpleEcontextStackEntry>() == 24);
const _: () = assert!(offset_of!(SimpleEcontextStackEntry, stack_econtext) == 0);
const _: () = assert!(offset_of!(SimpleEcontextStackEntry, xact_subxid) == 8);
const _: () = assert!(offset_of!(SimpleEcontextStackEntry, next) == 16);

static mut shared_simple_eval_estate: *mut EState = null_mut();
static mut simple_econtext_stack: *mut SimpleEcontextStackEntry = null_mut();

/*
 * In addition to the shared simple-eval EState, we have a shared resource
 * owner that holds refcounts on the CachedPlans for any "simple" expressions
 * we have evaluated in the current transaction.  This allows us to avoid
 * continually grabbing and releasing a plan refcount when a simple expression
 * is used over and over.  (DO blocks use their own resowner, in exactly the
 * same way described above for shared_simple_eval_estate.)
 */
static mut shared_simple_eval_resowner: ResourceOwner = null_mut();

/*
 * Memory management within a plpgsql function generally works with three
 * contexts:
 *
 * 1. Function-call-lifespan data, such as variable values, is kept in the
 * "main" context, a/k/a the "SPI Proc" context established by SPI_connect().
 * This is usually the CurrentMemoryContext while running code in this module
 * (which is not good, because careless coding can easily cause
 * function-lifespan memory leaks, but we live with it for now).
 *
 * 2. Some statement-execution routines need statement-lifespan workspace.
 * A suitable context is created on-demand by get_stmt_mcontext(), and must
 * be reset at the end of the requesting routine.  Error recovery will clean
 * it up automatically.  Nested statements requiring statement-lifespan
 * workspace will result in a stack of such contexts, see push_stmt_mcontext().
 *
 * 3. We use the eval_econtext's per-tuple memory context for expression
 * evaluation, and as a general-purpose workspace for short-lived allocations.
 * Such allocations usually aren't explicitly freed, but are left to be
 * cleaned up by a context reset, typically done by exec_eval_cleanup().
 *
 * These macros are for use in making short-lived allocations:
 */
/// ```c
/// #define get_eval_mcontext(estate) \
///     ((estate)->eval_econtext->ecxt_per_tuple_memory)
/// ```
#[inline(always)]
unsafe fn get_eval_mcontext(estate: *mut PLpgSQL_execstate) -> MemoryContext {
    (*(*estate).eval_econtext).ecxt_per_tuple_memory
}

/// ```c
/// #define eval_mcontext_alloc(estate, sz) \
///     MemoryContextAlloc(get_eval_mcontext(estate), sz)
/// ```
#[inline(always)]
unsafe fn eval_mcontext_alloc(estate: *mut PLpgSQL_execstate, sz: Size) -> *mut c_void {
    MemoryContextAlloc(get_eval_mcontext(estate), sz)
}

/// ```c
/// #define eval_mcontext_alloc0(estate, sz) \
///     MemoryContextAllocZero(get_eval_mcontext(estate), sz)
/// ```
#[inline(always)]
unsafe fn eval_mcontext_alloc0(estate: *mut PLpgSQL_execstate, sz: Size) -> *mut c_void {
    MemoryContextAllocZero(get_eval_mcontext(estate), sz)
}

/*
 * We use two session-wide hash tables for caching cast information.
 *
 * cast_expr_hash entries (of type plpgsql_CastExprHashEntry) hold compiled
 * expression trees for casts.  These survive for the life of the session and
 * are shared across all PL/pgSQL functions and DO blocks.  At some point it
 * might be worth invalidating them after pg_cast changes, but for the moment
 * we don't bother.
 *
 * There is a separate hash table shared_cast_hash (with entries of type
 * plpgsql_CastHashEntry) containing evaluation state trees for these
 * expressions, which are managed in the same way as simple expressions
 * (i.e., we assume cast expressions are always simple).
 *
 * As with simple expressions, DO blocks don't use the shared_cast_hash table
 * but must have their own evaluation state trees.  This isn't ideal, but we
 * don't want to deal with multiple simple_eval_estates within a DO block.
 */
#[repr(C)]
struct plpgsql_CastHashKey {
    /* lookup key for cast info */
    /* NB: we assume this struct contains no padding bytes */
    srctype: Oid,     /* source type for cast */
    dsttype: Oid,     /* destination type for cast */
    srctypmod: int32, /* source typmod for cast */
    dsttypmod: int32, /* destination typmod for cast */
}

const _: () = assert!(size_of::<plpgsql_CastHashKey>() == 16);
const _: () = assert!(offset_of!(plpgsql_CastHashKey, srctype) == 0);
const _: () = assert!(offset_of!(plpgsql_CastHashKey, dsttype) == 4);
const _: () = assert!(offset_of!(plpgsql_CastHashKey, srctypmod) == 8);
const _: () = assert!(offset_of!(plpgsql_CastHashKey, dsttypmod) == 12);

#[repr(C)]
struct plpgsql_CastExprHashEntry {
    /* cast_expr_hash table entry */
    key: plpgsql_CastHashKey,          /* hash key --- MUST BE FIRST */
    cast_expr: *mut Expr,              /* cast expression, or NULL if no-op cast */
    cast_cexpr: *mut CachedExpression, /* cached expression backing the above */
}

const _: () = assert!(size_of::<plpgsql_CastExprHashEntry>() == 32);
const _: () = assert!(offset_of!(plpgsql_CastExprHashEntry, key) == 0);
const _: () = assert!(offset_of!(plpgsql_CastExprHashEntry, cast_expr) == 16);
const _: () = assert!(offset_of!(plpgsql_CastExprHashEntry, cast_cexpr) == 24);

#[repr(C)]
struct plpgsql_CastHashEntry {
    /* cast_hash table entry */
    key: plpgsql_CastHashKey, /* hash key --- MUST BE FIRST */
    cast_centry: *mut plpgsql_CastExprHashEntry, /* link to matching expr entry */
    /* ExprState is valid only when cast_lxid matches current LXID */
    cast_exprstate: *mut ExprState, /* expression's eval tree */
    cast_in_use: bool,              /* true while we're executing eval tree */
    cast_lxid: LocalTransactionId,
}

const _: () = assert!(size_of::<plpgsql_CastHashEntry>() == 40);
const _: () = assert!(offset_of!(plpgsql_CastHashEntry, key) == 0);
const _: () = assert!(offset_of!(plpgsql_CastHashEntry, cast_centry) == 16);
const _: () = assert!(offset_of!(plpgsql_CastHashEntry, cast_exprstate) == 24);
const _: () = assert!(offset_of!(plpgsql_CastHashEntry, cast_in_use) == 32);
const _: () = assert!(offset_of!(plpgsql_CastHashEntry, cast_lxid) == 36);

static mut cast_expr_hash: *mut HTAB = null_mut();
static mut shared_cast_hash: *mut HTAB = null_mut();

/*
 * LOOP_RC_PROCESSING encapsulates common logic for looping statements to
 * handle return/exit/continue result codes from the loop body statement(s).
 * It's meant to be used like this:
 *
 *		int rc = PLPGSQL_RC_OK;
 *		for (...)
 *		{
 *			...
 *			rc = exec_stmts(estate, stmt->body);
 *			LOOP_RC_PROCESSING(stmt->label, break);
 *			...
 *		}
 *		return rc;
 *
 * If execution of the loop should terminate, LOOP_RC_PROCESSING will execute
 * "exit_action" (typically a "break" or "goto"), after updating "rc" to the
 * value the current statement should return.  If execution should continue,
 * LOOP_RC_PROCESSING will do nothing except reset "rc" to PLPGSQL_RC_OK.
 *
 * estate and rc are implicit arguments to the macro.
 * estate->exitlabel is examined and possibly updated.
 *
 * (Port: Rust macros cannot name the caller's locals, so estate and rc are
 * the macro's first two arguments: LOOP_RC_PROCESSING!(estate, rc,
 * (*stmt).label, break).)
 */
macro_rules! LOOP_RC_PROCESSING {
    ($estate:expr, $rc:ident, $looplabel:expr, $exit_action:expr) => {
        if $rc == PLPGSQL_RC_RETURN as c_int {
            /* RETURN, so propagate RC_RETURN out */
            $exit_action;
        } else if $rc == PLPGSQL_RC_EXIT as c_int {
            if (*$estate).exitlabel.is_null() {
                /* unlabeled EXIT terminates this loop */
                $rc = PLPGSQL_RC_OK as c_int;
                $exit_action;
            } else if !($looplabel).is_null() && strcmp($looplabel, (*$estate).exitlabel) == 0 {
                /* labeled EXIT matching this loop, so terminate loop */
                (*$estate).exitlabel = null_mut();
                $rc = PLPGSQL_RC_OK as c_int;
                $exit_action;
            } else {
                /* non-matching labeled EXIT, propagate RC_EXIT out */
                $exit_action;
            }
        } else if $rc == PLPGSQL_RC_CONTINUE as c_int {
            if (*$estate).exitlabel.is_null() {
                /* unlabeled CONTINUE matches this loop, so continue in loop */
                $rc = PLPGSQL_RC_OK as c_int;
            } else if !($looplabel).is_null() && strcmp($looplabel, (*$estate).exitlabel) == 0 {
                /* labeled CONTINUE matching this loop, so continue in loop */
                (*$estate).exitlabel = null_mut();
                $rc = PLPGSQL_RC_OK as c_int;
            } else {
                /* non-matching labeled CONTINUE, propagate RC_CONTINUE out */
                $exit_action;
            }
        } else {
            Assert!($rc == PLPGSQL_RC_OK as c_int);
        }
    };
}

/* State struct for count_param_references */
#[repr(C)]
struct count_param_references_context {
    paramid: c_int,
    count: c_int,
    last_param: *mut Param,
}

const _: () = assert!(size_of::<count_param_references_context>() == 16);
const _: () = assert!(offset_of!(count_param_references_context, paramid) == 0);
const _: () = assert!(offset_of!(count_param_references_context, count) == 4);
const _: () = assert!(offset_of!(count_param_references_context, last_param) == 8);

/************************************************************
 * Local function forward declarations
 *
 * (Port: Rust needs none.)
 ************************************************************/

/* ----------
 * plpgsql_exec_function	Called by the call handler for
 *				function execution.
 *
 * This is also used to execute inline code blocks (DO blocks).  The only
 * difference that this code is aware of is that for a DO block, we want
 * to use a private simple_eval_estate and a private simple_eval_resowner,
 * which are created and passed in by the caller.  For regular functions,
 * pass NULL, which implies using shared_simple_eval_estate and
 * shared_simple_eval_resowner.  (When using a private simple_eval_estate,
 * we must also use a private cast hashtable, but that's taken care of
 * within plpgsql_estate_setup.)
 * procedure_resowner is a resowner that will survive for the duration
 * of execution of this function/procedure.  It is needed only if we
 * are doing non-atomic execution and there are CALL or DO statements
 * in the function; otherwise it can be NULL.  We use it to hold refcounts
 * on the CALL/DO statements' plans.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_exec_function(
    func: *mut PLpgSQL_function,
    fcinfo: FunctionCallInfo,
    simple_eval_estate: *mut EState,
    simple_eval_resowner: ResourceOwner,
    procedure_resowner: ResourceOwner,
    atomic: bool,
) -> Datum {
    pg_func!(plpgsql_exec_function);
    let mut estate: PLpgSQL_execstate = zeroed(); /* uninitialized in the C */
    let mut plerrcontext: ErrorContextCallback = zeroed(); /* uninitialized in the C */
    let mut i: c_int;
    let rc: c_int;

    /*
     * Setup the execution state
     */
    plpgsql_estate_setup(
        &raw mut estate,
        func,
        (*fcinfo).resultinfo as *mut ReturnSetInfo,
        simple_eval_estate,
        simple_eval_resowner,
    );
    estate.procedure_resowner = procedure_resowner;
    estate.atomic = atomic;

    /*
     * Setup error traceback support for ereport()
     */
    plerrcontext.callback = Some(plpgsql_exec_error_callback);
    plerrcontext.arg = (&raw mut estate).cast();
    plerrcontext.previous = error_context_stack;
    error_context_stack = &raw mut plerrcontext;

    /*
     * Make local execution copies of all the datums
     */
    estate.err_text = c"during initialization of execution state".as_ptr(); /* gettext_noop */
    copy_plpgsql_datums(&raw mut estate, func);

    /*
     * Store the actual call argument values into the appropriate variables
     */
    estate.err_text = c"while storing call arguments into local variables".as_ptr(); /* gettext_noop */
    i = 0;
    while i < (*func).fn_nargs {
        let n: c_int = *(&raw const (*func).fn_argvarnos)
            .cast::<c_int>()
            .add(i as usize);

        match (**estate.datums.add(n as usize)).dtype {
            PLPGSQL_DTYPE_VAR => {
                let var: *mut PLpgSQL_var = *estate.datums.add(n as usize) as *mut PLpgSQL_var;

                assign_simple_var(
                    &raw mut estate,
                    var,
                    (*fcinfo_arg(fcinfo, i)).value,
                    (*fcinfo_arg(fcinfo, i)).isnull,
                    false,
                );

                /*
                 * If it's a varlena type, check to see if we received a
                 * R/W expanded-object pointer.  If so, we can commandeer
                 * the object rather than having to copy it.  If passed a
                 * R/O expanded pointer, just keep it as the value of the
                 * variable for the moment.  (We can change it to R/W if
                 * the variable gets modified, but that may very well
                 * never happen.)
                 *
                 * Also, force any flat array value to be stored in
                 * expanded form in our local variable, in hopes of
                 * improving efficiency of uses of the variable.  (This is
                 * a hack, really: why only arrays? Need more thought
                 * about which cases are likely to win.  See also
                 * typisarray-specific heuristic in exec_assign_value.)
                 */
                if !(*var).isnull && (*(*var).datatype).typlen as c_int == -1 {
                    if VARATT_IS_EXTERNAL_EXPANDED_RW(DatumGetPointer((*var).value)) {
                        /* take ownership of R/W object */
                        assign_simple_var(
                            &raw mut estate,
                            var,
                            TransferExpandedObject((*var).value, estate.datum_context),
                            false,
                            true,
                        );
                    } else if VARATT_IS_EXTERNAL_EXPANDED_RO(DatumGetPointer((*var).value)) {
                        /* R/O pointer, keep it as-is until assigned to */
                    } else if (*(*var).datatype).typisarray {
                        /* flat array, so force to expanded form */
                        assign_simple_var(
                            &raw mut estate,
                            var,
                            expand_array((*var).value, estate.datum_context, null_mut()),
                            false,
                            true,
                        );
                    }
                }
            }

            PLPGSQL_DTYPE_REC => {
                let rec: *mut PLpgSQL_rec = *estate.datums.add(n as usize) as *mut PLpgSQL_rec;

                if !(*fcinfo_arg(fcinfo, i)).isnull {
                    /* Assign row value from composite datum */
                    exec_move_row_from_datum(
                        &raw mut estate,
                        rec as *mut PLpgSQL_variable,
                        (*fcinfo_arg(fcinfo, i)).value,
                    );
                } else {
                    /* If arg is null, set variable to null */
                    exec_move_row(
                        &raw mut estate,
                        rec as *mut PLpgSQL_variable,
                        null_mut(),
                        null_mut(),
                    );
                }
                /* clean up after exec_move_row() */
                exec_eval_cleanup(&raw mut estate);
            }

            _ => {
                /* Anything else should not be an argument variable */
                elog!(
                    ERROR,
                    "unrecognized dtype: %d",
                    (**(*func).datums.add(i as usize)).dtype as c_int
                );
            }
        }
        i += 1;
    }

    estate.err_text = c"during function entry".as_ptr(); /* gettext_noop */

    /*
     * Set the magic variable FOUND to false
     */
    exec_set_found(&raw mut estate, false);

    /*
     * Let the instrumentation plugin peek at this function
     */
    if !(*plpgsql_plugin_ptr).is_null() && (**plpgsql_plugin_ptr).func_beg.is_some() {
        ((**plpgsql_plugin_ptr).func_beg.unwrap_unchecked())(&raw mut estate, func);
    }

    /*
     * Now call the toplevel block of statements
     */
    estate.err_text = null();
    rc = exec_toplevel_block(&raw mut estate, (*func).action);
    if rc != PLPGSQL_RC_RETURN as c_int {
        /* read by plpgsql_exec_error_callback, through error_context_stack */
        #[allow(unused_assignments)]
        {
            estate.err_text = null();
        }
        ereport!(
            ERROR,
            errcode(ERRCODE_S_R_E_FUNCTION_EXECUTED_NO_RETURN_STATEMENT),
            errmsg!("control reached end of function without RETURN")
        );
    }

    /*
     * We got a return value - process it
     */
    estate.err_text = c"while casting return value to function's return type".as_ptr(); /* gettext_noop */

    (*fcinfo).isnull = estate.retisnull;

    if estate.retisset {
        let rsi: *mut ReturnSetInfo = estate.rsi;

        /* Check caller can handle a set result */
        if rsi.is_null() || !IsA(rsi, T_ReturnSetInfo) {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("set-valued function called in context that cannot accept a set")
            );
        }

        if ((*rsi).allowedModes & SFRM_Materialize as c_int) == 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("materialize mode required, but it is not allowed in this context")
            );
        }

        (*rsi).returnMode = SFRM_Materialize;

        /* If we produced any tuples, send back the result */
        if !estate.tuple_store.is_null() {
            let oldcxt: MemoryContext;

            (*rsi).setResult = estate.tuple_store;
            oldcxt = MemoryContextSwitchTo(estate.tuple_store_cxt);
            (*rsi).setDesc = CreateTupleDescCopy(estate.tuple_store_desc);
            MemoryContextSwitchTo(oldcxt);
        }
        estate.retval = 0 as Datum;
        (*fcinfo).isnull = true;
    } else if !estate.retisnull {
        /*
         * Cast result value to function's declared result type, and copy it
         * out to the upper executor memory context.  We must treat tuple
         * results specially in order to deal with cases like rowtypes
         * involving dropped columns.
         */
        if estate.retistuple {
            /* Don't need coercion if rowtype is known to match */
            if (*func).fn_rettype == estate.rettype && (*func).fn_rettype != RECORDOID as Oid {
                /*
                 * Copy the tuple result into upper executor memory context.
                 * However, if we have a R/W expanded datum, we can just
                 * transfer its ownership out to the upper context.
                 */
                estate.retval = SPI_datumTransfer(estate.retval, false, -1);
            } else {
                /*
                 * Need to look up the expected result type.  XXX would be
                 * better to cache the tupdesc instead of repeating
                 * get_call_result_type(), but the only easy place to save it
                 * is in the PLpgSQL_function struct, and that's too
                 * long-lived: composite types could change during the
                 * existence of a PLpgSQL_function.
                 */
                let mut resultTypeId: Oid = InvalidOid; /* uninitialized in the C */
                let mut tupdesc: TupleDesc = null_mut(); /* uninitialized in the C */

                match get_call_result_type(fcinfo, &raw mut resultTypeId, &raw mut tupdesc) {
                    TYPEFUNC_COMPOSITE => {
                        /* got the expected result rowtype, now coerce it */
                        coerce_function_result_tuple(&raw mut estate, tupdesc);
                    }
                    TYPEFUNC_COMPOSITE_DOMAIN => {
                        /* got the expected result rowtype, now coerce it */
                        coerce_function_result_tuple(&raw mut estate, tupdesc);
                        /* and check domain constraints */
                        /* XXX allowing caching here would be good, too */
                        domain_check(estate.retval, false, resultTypeId, null_mut(), null_mut());
                    }
                    TYPEFUNC_RECORD => {
                        /*
                         * Failed to determine actual type of RECORD.  We
                         * could raise an error here, but what this means in
                         * practice is that the caller is expecting any old
                         * generic rowtype, so we don't really need to be
                         * restrictive.  Pass back the generated result as-is.
                         */
                        estate.retval = SPI_datumTransfer(estate.retval, false, -1);
                    }
                    _ => {
                        /* shouldn't get here if retistuple is true ... */
                        elog!(ERROR, "return type must be a row type");
                    }
                }
            }
        } else {
            /* Scalar case: use exec_cast_value */
            estate.retval = exec_cast_value(
                &raw mut estate,
                estate.retval,
                &raw mut (*fcinfo).isnull,
                estate.rettype,
                -1,
                (*func).fn_rettype,
                -1,
            );

            /*
             * If the function's return type isn't by value, copy the value
             * into upper executor memory context.  However, if we have a R/W
             * expanded datum, we can just transfer its ownership out to the
             * upper executor context.
             */
            if !(*fcinfo).isnull && !(*func).fn_retbyval {
                estate.retval =
                    SPI_datumTransfer(estate.retval, false, (*func).fn_rettyplen as c_int);
            }
        }
    } else {
        /*
         * We're returning a NULL, which normally requires no conversion work
         * regardless of datatypes.  But, if we are casting it to a domain
         * return type, we'd better check that the domain's constraints pass.
         */
        if (*func).fn_retisdomain {
            estate.retval = exec_cast_value(
                &raw mut estate,
                estate.retval,
                &raw mut (*fcinfo).isnull,
                estate.rettype,
                -1,
                (*func).fn_rettype,
                -1,
            );
        }
    }

    estate.err_text = c"during function exit".as_ptr(); /* gettext_noop */

    /*
     * Let the instrumentation plugin peek at this function
     */
    if !(*plpgsql_plugin_ptr).is_null() && (**plpgsql_plugin_ptr).func_end.is_some() {
        ((**plpgsql_plugin_ptr).func_end.unwrap_unchecked())(&raw mut estate, func);
    }

    /* Clean up any leftover temporary memory */
    plpgsql_destroy_econtext(&raw mut estate);
    exec_eval_cleanup(&raw mut estate);
    /* stmt_mcontext will be destroyed when function's main context is */

    /*
     * Pop the error context stack
     */
    error_context_stack = plerrcontext.previous;

    /*
     * Return the function's result
     */
    estate.retval
}

/// `fcinfo->args[i]`: the address of the i'th element of the flexible
/// array member.
#[inline(always)]
unsafe fn fcinfo_arg(fcinfo: FunctionCallInfo, i: c_int) -> *mut NullableDatum {
    (&raw mut (*fcinfo).args)
        .cast::<NullableDatum>()
        .add(i as usize)
}

/*
 * Helper for plpgsql_exec_function: coerce composite result to the specified
 * tuple descriptor, and copy it out to upper executor memory.  This is split
 * out mostly for cosmetic reasons --- the logic would be very deeply nested
 * otherwise.
 *
 * estate->retval is updated in-place.
 */
unsafe fn coerce_function_result_tuple(estate: *mut PLpgSQL_execstate, tupdesc: TupleDesc) {
    let mut rettup: HeapTuple;
    let retdesc: TupleDesc;
    let tupmap: *mut TupleConversionMap;

    /* We assume exec_stmt_return verified that result is composite */
    Assert!(type_is_rowtype((*estate).rettype));

    /* We can special-case expanded records for speed */
    if VARATT_IS_EXTERNAL_EXPANDED(DatumGetPointer((*estate).retval)) {
        let erh: *mut ExpandedRecordHeader =
            DatumGetEOHP((*estate).retval) as *mut ExpandedRecordHeader;

        Assert!((*erh).er_magic == ER_MAGIC);

        /* Extract record's TupleDesc */
        retdesc = expanded_record_get_tupdesc(erh);

        /* check rowtype compatibility */
        tupmap = convert_tuples_by_position(
            retdesc,
            tupdesc,
            c"returned record type does not match expected record type".as_ptr(), /* gettext_noop */
        );

        /* it might need conversion */
        if !tupmap.is_null() {
            rettup = expanded_record_get_tuple(erh);
            Assert!(!rettup.is_null());
            rettup = execute_attr_map_tuple(rettup, tupmap);

            /*
             * Copy tuple to upper executor memory, as a tuple Datum.  Make
             * sure it is labeled with the caller-supplied tuple type.
             */
            (*estate).retval = PointerGetDatum(SPI_returntuple(rettup, tupdesc));
            /* no need to free map, we're about to return anyway */
        } else if !((*tupdesc).tdtypeid == (*erh).er_decltypeid
            || ((*tupdesc).tdtypeid == RECORDOID as Oid && !ExpandedRecordIsDomain(erh)))
        {
            /*
             * The expanded record has the right physical tupdesc, but the
             * wrong type ID.  (Typically, the expanded record is RECORDOID
             * but the function is declared to return a named composite type.
             * As in exec_move_row_from_datum, we don't allow returning a
             * composite-domain record from a function declared to return
             * RECORD.)  So we must flatten the record to a tuple datum and
             * overwrite its type fields with the right thing.  spi.c doesn't
             * provide any easy way to deal with this case, so we end up
             * duplicating the guts of datumCopy() :-(
             */
            let resultsize: Size;
            let tuphdr: HeapTupleHeader;

            resultsize = EOH_get_flat_size(&raw mut (*erh).hdr);
            tuphdr = SPI_palloc(resultsize) as HeapTupleHeader;
            EOH_flatten_into(&raw mut (*erh).hdr, tuphdr.cast(), resultsize);
            heap_datum_update_type(tuphdr, tupdesc);
            (*estate).retval = PointerGetDatum(tuphdr);
        } else {
            /*
             * We need only copy result into upper executor memory context.
             * However, if we have a R/W expanded datum, we can just transfer
             * its ownership out to the upper executor context.
             */
            (*estate).retval = SPI_datumTransfer((*estate).retval, false, -1);
        }
    } else {
        /* Convert composite datum to a HeapTuple and TupleDesc */
        let mut tmptup: MaybeUninit<HeapTupleData> = MaybeUninit::uninit();

        retdesc = deconstruct_composite_datum((*estate).retval, tmptup.as_mut_ptr());
        rettup = tmptup.as_mut_ptr();

        /* check rowtype compatibility */
        tupmap = convert_tuples_by_position(
            retdesc,
            tupdesc,
            c"returned record type does not match expected record type".as_ptr(), /* gettext_noop */
        );

        /* it might need conversion */
        if !tupmap.is_null() {
            rettup = execute_attr_map_tuple(rettup, tupmap);
        }

        /*
         * Copy tuple to upper executor memory, as a tuple Datum.  Make sure
         * it is labeled with the caller-supplied tuple type.
         */
        (*estate).retval = PointerGetDatum(SPI_returntuple(rettup, tupdesc));

        /* no need to free map, we're about to return anyway */

        ReleaseTupleDesc(retdesc);
    }
}

/* ----------
 * plpgsql_exec_trigger		Called by the call handler for
 *				trigger execution.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_exec_trigger(
    func: *mut PLpgSQL_function,
    trigdata: *mut TriggerData,
) -> HeapTuple {
    pg_func!(plpgsql_exec_trigger);
    let mut estate: PLpgSQL_execstate = zeroed(); /* uninitialized in the C */
    let mut plerrcontext: ErrorContextCallback = zeroed(); /* uninitialized in the C */
    let mut rc: c_int;
    let tupdesc: TupleDesc;
    let rec_new: *mut PLpgSQL_rec;
    let rec_old: *mut PLpgSQL_rec;
    let mut rettup: HeapTuple;

    /*
     * Setup the execution state
     */
    plpgsql_estate_setup(&raw mut estate, func, null_mut(), null_mut(), null_mut());
    estate.trigdata = trigdata;

    /*
     * Setup error traceback support for ereport()
     */
    plerrcontext.callback = Some(plpgsql_exec_error_callback);
    plerrcontext.arg = (&raw mut estate).cast();
    plerrcontext.previous = error_context_stack;
    error_context_stack = &raw mut plerrcontext;

    /*
     * Make local execution copies of all the datums
     */
    estate.err_text = c"during initialization of execution state".as_ptr(); /* gettext_noop */
    copy_plpgsql_datums(&raw mut estate, func);

    /*
     * Put the OLD and NEW tuples into record variables
     *
     * We set up expanded records for both variables even though only one may
     * have a value.  This allows record references to succeed in functions
     * that are used for multiple trigger types.  For example, we might have a
     * test like "if (TG_OP = 'INSERT' and NEW.foo = 'xyz')", which should
     * work regardless of the current trigger type.  If a value is actually
     * fetched from an unsupplied tuple, it will read as NULL.
     */
    tupdesc = RelationGetDescr((*trigdata).tg_relation);

    rec_new = *estate.datums.add((*func).new_varno as usize) as *mut PLpgSQL_rec;
    rec_old = *estate.datums.add((*func).old_varno as usize) as *mut PLpgSQL_rec;

    (*rec_new).erh = make_expanded_record_from_tupdesc(tupdesc, estate.datum_context);
    (*rec_old).erh = make_expanded_record_from_exprecord((*rec_new).erh, estate.datum_context);

    if TRIGGER_FIRED_FOR_ROW((*trigdata).tg_event) == 0 {
        /*
         * Per-statement triggers don't use OLD/NEW variables
         */
    } else if TRIGGER_FIRED_BY_INSERT((*trigdata).tg_event) {
        expanded_record_set_tuple((*rec_new).erh, (*trigdata).tg_trigtuple, false, false);
    } else if TRIGGER_FIRED_BY_UPDATE((*trigdata).tg_event) {
        expanded_record_set_tuple((*rec_new).erh, (*trigdata).tg_newtuple, false, false);
        expanded_record_set_tuple((*rec_old).erh, (*trigdata).tg_trigtuple, false, false);

        /*
         * In BEFORE trigger, stored generated columns are not computed yet,
         * so make them null in the NEW row.  (Only needed in UPDATE branch;
         * in the INSERT case, they are already null, but in UPDATE, the field
         * still contains the old value.)  Alternatively, we could construct a
         * whole new row structure without the generated columns, but this way
         * seems more efficient and potentially less confusing.
         */
        if !(*tupdesc).constr.is_null()
            && (*(*tupdesc).constr).has_generated_stored
            && TRIGGER_FIRED_BEFORE((*trigdata).tg_event)
        {
            let mut i: c_int = 0;
            while i < (*tupdesc).natts {
                if (*TupleDescAttr(tupdesc, i)).attgenerated == ATTRIBUTE_GENERATED_STORED as c_char
                {
                    expanded_record_set_field_internal(
                        (*rec_new).erh,
                        i + 1,
                        0 as Datum,
                        true, /* isnull */
                        false,
                        false,
                    );
                }
                i += 1;
            }
        }
    } else if TRIGGER_FIRED_BY_DELETE((*trigdata).tg_event) {
        expanded_record_set_tuple((*rec_old).erh, (*trigdata).tg_trigtuple, false, false);
    } else {
        elog!(
            ERROR,
            "unrecognized trigger action: not INSERT, DELETE, or UPDATE"
        );
    }

    /* Make transition tables visible to this SPI connection */
    rc = SPI_register_trigger_data(trigdata);
    Assert!(rc >= 0);

    estate.err_text = c"during function entry".as_ptr(); /* gettext_noop */

    /*
     * Set the magic variable FOUND to false
     */
    exec_set_found(&raw mut estate, false);

    /*
     * Let the instrumentation plugin peek at this function
     */
    if !(*plpgsql_plugin_ptr).is_null() && (**plpgsql_plugin_ptr).func_beg.is_some() {
        ((**plpgsql_plugin_ptr).func_beg.unwrap_unchecked())(&raw mut estate, func);
    }

    /*
     * Now call the toplevel block of statements
     */
    estate.err_text = null();
    rc = exec_toplevel_block(&raw mut estate, (*func).action);
    if rc != PLPGSQL_RC_RETURN as c_int {
        /* read by plpgsql_exec_error_callback, through error_context_stack */
        #[allow(unused_assignments)]
        {
            estate.err_text = null();
        }
        ereport!(
            ERROR,
            errcode(ERRCODE_S_R_E_FUNCTION_EXECUTED_NO_RETURN_STATEMENT),
            errmsg!("control reached end of trigger procedure without RETURN")
        );
    }

    estate.err_text = c"during function exit".as_ptr(); /* gettext_noop */

    if estate.retisset {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!("trigger procedure cannot return a set")
        );
    }

    /*
     * Check that the returned tuple structure has the same attributes, the
     * relation that fired the trigger has. A per-statement trigger always
     * needs to return NULL, so we ignore any return value the function itself
     * produces (XXX: is this a good idea?)
     *
     * XXX This way it is possible, that the trigger returns a tuple where
     * attributes don't have the correct atttypmod's length. It's up to the
     * trigger's programmer to ensure that this doesn't happen. Jan
     */
    if estate.retisnull || TRIGGER_FIRED_FOR_ROW((*trigdata).tg_event) == 0 {
        rettup = null_mut();
    } else {
        let retdesc: TupleDesc;
        let tupmap: *mut TupleConversionMap;

        /* We assume exec_stmt_return verified that result is composite */
        Assert!(type_is_rowtype(estate.rettype));

        /* We can special-case expanded records for speed */
        if VARATT_IS_EXTERNAL_EXPANDED(DatumGetPointer(estate.retval)) {
            let erh: *mut ExpandedRecordHeader =
                DatumGetEOHP(estate.retval) as *mut ExpandedRecordHeader;

            Assert!((*erh).er_magic == ER_MAGIC);

            /* Extract HeapTuple and TupleDesc */
            rettup = expanded_record_get_tuple(erh);
            Assert!(!rettup.is_null());
            retdesc = expanded_record_get_tupdesc(erh);

            if retdesc != RelationGetDescr((*trigdata).tg_relation) {
                /* check rowtype compatibility */
                tupmap = convert_tuples_by_position(
                    retdesc,
                    RelationGetDescr((*trigdata).tg_relation),
                    c"returned row structure does not match the structure of the triggering table"
                        .as_ptr(), /* gettext_noop */
                );
                /* it might need conversion */
                if !tupmap.is_null() {
                    rettup = execute_attr_map_tuple(rettup, tupmap);
                }
                /* no need to free map, we're about to return anyway */
            }

            /*
             * Copy tuple to upper executor memory.  But if user just did
             * "return new" or "return old" without changing anything, there's
             * no need to copy; we can return the original tuple (which will
             * save a few cycles in trigger.c as well as here).
             */
            if rettup != (*trigdata).tg_newtuple && rettup != (*trigdata).tg_trigtuple {
                rettup = SPI_copytuple(rettup);
            }
        } else {
            /* Convert composite datum to a HeapTuple and TupleDesc */
            let mut tmptup: MaybeUninit<HeapTupleData> = MaybeUninit::uninit();

            retdesc = deconstruct_composite_datum(estate.retval, tmptup.as_mut_ptr());
            rettup = tmptup.as_mut_ptr();

            /* check rowtype compatibility */
            tupmap = convert_tuples_by_position(
                retdesc,
                RelationGetDescr((*trigdata).tg_relation),
                c"returned row structure does not match the structure of the triggering table"
                    .as_ptr(), /* gettext_noop */
            );
            /* it might need conversion */
            if !tupmap.is_null() {
                rettup = execute_attr_map_tuple(rettup, tupmap);
            }

            ReleaseTupleDesc(retdesc);
            /* no need to free map, we're about to return anyway */

            /* Copy tuple to upper executor memory */
            rettup = SPI_copytuple(rettup);
        }
    }

    /*
     * Let the instrumentation plugin peek at this function
     */
    if !(*plpgsql_plugin_ptr).is_null() && (**plpgsql_plugin_ptr).func_end.is_some() {
        ((**plpgsql_plugin_ptr).func_end.unwrap_unchecked())(&raw mut estate, func);
    }

    /* Clean up any leftover temporary memory */
    plpgsql_destroy_econtext(&raw mut estate);
    exec_eval_cleanup(&raw mut estate);
    /* stmt_mcontext will be destroyed when function's main context is */

    /*
     * Pop the error context stack
     */
    error_context_stack = plerrcontext.previous;

    /*
     * Return the trigger's result
     */
    rettup
}

/* ----------
 * plpgsql_exec_event_trigger		Called by the call handler for
 *				event trigger execution.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_exec_event_trigger(
    func: *mut PLpgSQL_function,
    trigdata: *mut EventTriggerData,
) {
    pg_func!(plpgsql_exec_event_trigger);
    let mut estate: PLpgSQL_execstate = zeroed(); /* uninitialized in the C */
    let mut plerrcontext: ErrorContextCallback = zeroed(); /* uninitialized in the C */
    let rc: c_int;

    /*
     * Setup the execution state
     */
    plpgsql_estate_setup(&raw mut estate, func, null_mut(), null_mut(), null_mut());
    estate.evtrigdata = trigdata;

    /*
     * Setup error traceback support for ereport()
     */
    plerrcontext.callback = Some(plpgsql_exec_error_callback);
    plerrcontext.arg = (&raw mut estate).cast();
    plerrcontext.previous = error_context_stack;
    error_context_stack = &raw mut plerrcontext;

    /*
     * Make local execution copies of all the datums
     */
    estate.err_text = c"during initialization of execution state".as_ptr(); /* gettext_noop */
    copy_plpgsql_datums(&raw mut estate, func);

    estate.err_text = c"during function entry".as_ptr(); /* gettext_noop */

    /*
     * Set the magic variable FOUND to false
     */
    exec_set_found(&raw mut estate, false);

    /*
     * Let the instrumentation plugin peek at this function
     */
    if !(*plpgsql_plugin_ptr).is_null() && (**plpgsql_plugin_ptr).func_beg.is_some() {
        ((**plpgsql_plugin_ptr).func_beg.unwrap_unchecked())(&raw mut estate, func);
    }

    /*
     * Now call the toplevel block of statements
     */
    estate.err_text = null();
    rc = exec_toplevel_block(&raw mut estate, (*func).action);
    if rc != PLPGSQL_RC_RETURN as c_int {
        /* read by plpgsql_exec_error_callback, through error_context_stack */
        #[allow(unused_assignments)]
        {
            estate.err_text = null();
        }
        ereport!(
            ERROR,
            errcode(ERRCODE_S_R_E_FUNCTION_EXECUTED_NO_RETURN_STATEMENT),
            errmsg!("control reached end of trigger procedure without RETURN")
        );
    }

    estate.err_text = c"during function exit".as_ptr(); /* gettext_noop */

    /*
     * Let the instrumentation plugin peek at this function
     */
    if !(*plpgsql_plugin_ptr).is_null() && (**plpgsql_plugin_ptr).func_end.is_some() {
        ((**plpgsql_plugin_ptr).func_end.unwrap_unchecked())(&raw mut estate, func);
    }

    /* Clean up any leftover temporary memory */
    plpgsql_destroy_econtext(&raw mut estate);
    exec_eval_cleanup(&raw mut estate);
    /* stmt_mcontext will be destroyed when function's main context is */

    /*
     * Pop the error context stack
     */
    error_context_stack = plerrcontext.previous;
}

/*
 * error context callback to let us supply a call-stack traceback
 */
unsafe extern "C" fn plpgsql_exec_error_callback(arg: *mut c_void) {
    let estate: *mut PLpgSQL_execstate = arg as *mut PLpgSQL_execstate;
    let err_lineno: c_int;

    /*
     * If err_var is set, report the variable's declaration line number.
     * Otherwise, if err_stmt is set, report the err_stmt's line number.  When
     * err_stmt is not set, we're in function entry/exit, or some such place
     * not attached to a specific line number.
     */
    if !(*estate).err_var.is_null() {
        err_lineno = (*(*estate).err_var).lineno;
    } else if !(*estate).err_stmt.is_null() {
        err_lineno = (*(*estate).err_stmt).lineno;
    } else {
        err_lineno = 0;
    }

    if !(*estate).err_text.is_null() {
        /*
         * We don't expend the cycles to run gettext() on err_text unless we
         * actually need it.  Therefore, places that set up err_text should
         * use gettext_noop() to ensure the strings get recorded in the
         * message dictionary.
         */
        if err_lineno > 0 {
            /*
             * translator: last %s is a phrase such as "during statement block
             * local variable initialization"
             */
            errcontext!(
                "PL/pgSQL function %s line %d %s",
                (*(*estate).func).fn_signature,
                err_lineno,
                dgettext(TEXTDOMAIN.as_ptr(), (*estate).err_text)
            );
        } else {
            /*
             * translator: last %s is a phrase such as "while storing call
             * arguments into local variables"
             */
            errcontext!(
                "PL/pgSQL function %s %s",
                (*(*estate).func).fn_signature,
                dgettext(TEXTDOMAIN.as_ptr(), (*estate).err_text)
            );
        }
    } else if !(*estate).err_stmt.is_null() && err_lineno > 0 {
        /* translator: last %s is a plpgsql statement type name */
        errcontext!(
            "PL/pgSQL function %s line %d at %s",
            (*(*estate).func).fn_signature,
            err_lineno,
            plpgsql_stmt_typename((*estate).err_stmt)
        );
    } else {
        errcontext!("PL/pgSQL function %s", (*(*estate).func).fn_signature);
    }
}

/*
 * error context callback used for "SELECT simple-expr INTO var"
 *
 * This should match the behavior of spi.c's _SPI_error_callback(),
 * so that the construct still reports errors the same as it did
 * before we optimized it with the simple-expression code path.
 */
unsafe extern "C" fn plpgsql_execsql_error_callback(arg: *mut c_void) {
    let expr: *mut PLpgSQL_expr = arg as *mut PLpgSQL_expr;
    let query: *const c_char = (*expr).query;
    let syntaxerrposition: c_int;

    /*
     * If there is a syntax error position, convert to internal syntax error;
     * otherwise treat the query as an item of context stack
     */
    syntaxerrposition = geterrposition();
    if syntaxerrposition > 0 {
        errposition(0);
        internalerrposition(syntaxerrposition);
        internalerrquery(query);
    } else {
        errcontext!("SQL statement \"%s\"", query);
    }
}

/* ----------
 * Support function for initializing local execution variables
 * ----------
 */
unsafe fn copy_plpgsql_datums(estate: *mut PLpgSQL_execstate, func: *mut PLpgSQL_function) {
    pg_func!(copy_plpgsql_datums);
    let ndatums: c_int = (*estate).ndatums;
    let indatums: *mut *mut PLpgSQL_datum;
    let outdatums: *mut *mut PLpgSQL_datum;
    let workspace: *mut c_char;
    let mut ws_next: *mut c_char;
    let mut i: c_int;

    /* Allocate local datum-pointer array */
    (*estate).datums = palloc_array::<*mut PLpgSQL_datum>(ndatums as Size);

    /*
     * To reduce palloc overhead, we make a single palloc request for all the
     * space needed for locally-instantiated datums.
     */
    workspace = palloc((*func).copiable_size) as *mut c_char;
    ws_next = workspace;

    /* Fill datum-pointer array, copying datums into workspace as needed */
    indatums = (*func).datums;
    outdatums = (*estate).datums;
    i = 0;
    while i < ndatums {
        let indatum: *mut PLpgSQL_datum = *indatums.add(i as usize);
        let outdatum: *mut PLpgSQL_datum;

        /* This must agree with plpgsql_finish_datums on what is copiable */
        match (*indatum).dtype {
            PLPGSQL_DTYPE_VAR | PLPGSQL_DTYPE_PROMISE => {
                outdatum = ws_next as *mut PLpgSQL_datum;
                memcpy(
                    outdatum.cast(),
                    indatum as *const c_void,
                    size_of::<PLpgSQL_var>(),
                );
                ws_next = ws_next.add(MAXALIGN(size_of::<PLpgSQL_var>()));
            }

            PLPGSQL_DTYPE_REC => {
                outdatum = ws_next as *mut PLpgSQL_datum;
                memcpy(
                    outdatum.cast(),
                    indatum as *const c_void,
                    size_of::<PLpgSQL_rec>(),
                );
                ws_next = ws_next.add(MAXALIGN(size_of::<PLpgSQL_rec>()));
            }

            PLPGSQL_DTYPE_ROW | PLPGSQL_DTYPE_RECFIELD => {
                /*
                 * These datum records are read-only at runtime, so no need to
                 * copy them (well, RECFIELD contains cached data, but we'd
                 * just as soon centralize the caching anyway).
                 */
                outdatum = indatum;
            }

            _ => {
                elog!(ERROR, "unrecognized dtype: %d", (*indatum).dtype as c_int);
                /* outdatum = NULL;	keep compiler quiet */
            }
        }

        *outdatums.add(i as usize) = outdatum;
        i += 1;
    }

    Assert!(ws_next == workspace.add((*func).copiable_size));
}

/*
 * If the variable has an armed "promise", compute the promised value
 * and assign it to the variable.
 * The assignment automatically disarms the promise.
 */
unsafe fn plpgsql_fulfill_promise(estate: *mut PLpgSQL_execstate, var: *mut PLpgSQL_var) {
    pg_func!(plpgsql_fulfill_promise);
    let oldcontext: MemoryContext;

    if (*var).promise == PLPGSQL_PROMISE_NONE {
        return; /* nothing to do */
    }

    /*
     * This will typically be invoked in a short-lived context such as the
     * mcontext.  We must create variable values in the estate's datum
     * context.  This quick-and-dirty solution risks leaking some additional
     * cruft there, but since any one promise is honored at most once per
     * function call, it's probably not worth being more careful.
     */
    oldcontext = MemoryContextSwitchTo((*estate).datum_context);

    match (*var).promise {
        PLPGSQL_PROMISE_TG_NAME => {
            if (*estate).trigdata.is_null() {
                elog!(ERROR, "trigger promise is not in a trigger function");
            }
            assign_simple_var(
                estate,
                var,
                DirectFunctionCall1(
                    namein,
                    CStringGetDatum((*(*(*estate).trigdata).tg_trigger).tgname),
                ),
                false,
                true,
            );
        }

        PLPGSQL_PROMISE_TG_WHEN => {
            if (*estate).trigdata.is_null() {
                elog!(ERROR, "trigger promise is not in a trigger function");
            }
            if TRIGGER_FIRED_BEFORE((*(*estate).trigdata).tg_event) {
                assign_text_var(estate, var, c"BEFORE".as_ptr());
            } else if TRIGGER_FIRED_AFTER((*(*estate).trigdata).tg_event) {
                assign_text_var(estate, var, c"AFTER".as_ptr());
            } else if TRIGGER_FIRED_INSTEAD((*(*estate).trigdata).tg_event) {
                assign_text_var(estate, var, c"INSTEAD OF".as_ptr());
            } else {
                elog!(
                    ERROR,
                    "unrecognized trigger execution time: not BEFORE, AFTER, or INSTEAD OF"
                );
            }
        }

        PLPGSQL_PROMISE_TG_LEVEL => {
            if (*estate).trigdata.is_null() {
                elog!(ERROR, "trigger promise is not in a trigger function");
            }
            if TRIGGER_FIRED_FOR_ROW((*(*estate).trigdata).tg_event) != 0 {
                assign_text_var(estate, var, c"ROW".as_ptr());
            } else if TRIGGER_FIRED_FOR_STATEMENT((*(*estate).trigdata).tg_event) {
                assign_text_var(estate, var, c"STATEMENT".as_ptr());
            } else {
                elog!(
                    ERROR,
                    "unrecognized trigger event type: not ROW or STATEMENT"
                );
            }
        }

        PLPGSQL_PROMISE_TG_OP => {
            if (*estate).trigdata.is_null() {
                elog!(ERROR, "trigger promise is not in a trigger function");
            }
            if TRIGGER_FIRED_BY_INSERT((*(*estate).trigdata).tg_event) {
                assign_text_var(estate, var, c"INSERT".as_ptr());
            } else if TRIGGER_FIRED_BY_UPDATE((*(*estate).trigdata).tg_event) {
                assign_text_var(estate, var, c"UPDATE".as_ptr());
            } else if TRIGGER_FIRED_BY_DELETE((*(*estate).trigdata).tg_event) {
                assign_text_var(estate, var, c"DELETE".as_ptr());
            } else if TRIGGER_FIRED_BY_TRUNCATE((*(*estate).trigdata).tg_event) {
                assign_text_var(estate, var, c"TRUNCATE".as_ptr());
            } else {
                elog!(
                    ERROR,
                    "unrecognized trigger action: not INSERT, DELETE, UPDATE, or TRUNCATE"
                );
            }
        }

        PLPGSQL_PROMISE_TG_RELID => {
            if (*estate).trigdata.is_null() {
                elog!(ERROR, "trigger promise is not in a trigger function");
            }
            assign_simple_var(
                estate,
                var,
                ObjectIdGetDatum((*(*(*estate).trigdata).tg_relation).rd_id),
                false,
                false,
            );
        }

        PLPGSQL_PROMISE_TG_TABLE_NAME => {
            if (*estate).trigdata.is_null() {
                elog!(ERROR, "trigger promise is not in a trigger function");
            }
            assign_simple_var(
                estate,
                var,
                DirectFunctionCall1(
                    namein,
                    CStringGetDatum(RelationGetRelationName((*(*estate).trigdata).tg_relation)),
                ),
                false,
                true,
            );
        }

        PLPGSQL_PROMISE_TG_TABLE_SCHEMA => {
            if (*estate).trigdata.is_null() {
                elog!(ERROR, "trigger promise is not in a trigger function");
            }
            assign_simple_var(
                estate,
                var,
                DirectFunctionCall1(
                    namein,
                    CStringGetDatum(get_namespace_name(RelationGetNamespace(
                        (*(*estate).trigdata).tg_relation,
                    ))),
                ),
                false,
                true,
            );
        }

        PLPGSQL_PROMISE_TG_NARGS => {
            if (*estate).trigdata.is_null() {
                elog!(ERROR, "trigger promise is not in a trigger function");
            }
            assign_simple_var(
                estate,
                var,
                Int16GetDatum((*(*(*estate).trigdata).tg_trigger).tgnargs),
                false,
                false,
            );
        }

        PLPGSQL_PROMISE_TG_ARGV => {
            if (*estate).trigdata.is_null() {
                elog!(ERROR, "trigger promise is not in a trigger function");
            }
            if (*(*(*estate).trigdata).tg_trigger).tgnargs > 0 {
                /*
                 * For historical reasons, tg_argv[] subscripts start at zero
                 * not one.  So we can't use construct_array().
                 */
                let nelems: c_int = (*(*(*estate).trigdata).tg_trigger).tgnargs as c_int;
                let elems: *mut Datum;
                let mut dims: [c_int; 1] = [0; 1]; /* uninitialized in the C */
                let mut lbs: [c_int; 1] = [0; 1]; /* uninitialized in the C */
                let mut i: c_int;

                elems = palloc_array::<Datum>(nelems as Size);
                i = 0;
                while i < nelems {
                    *elems.add(i as usize) = CStringGetTextDatum(
                        *(*(*(*estate).trigdata).tg_trigger).tgargs.add(i as usize),
                    );
                    i += 1;
                }
                dims[0] = nelems;
                lbs[0] = 0;

                assign_simple_var(
                    estate,
                    var,
                    PointerGetDatum(construct_md_array(
                        elems,
                        null_mut(),
                        1,
                        dims.as_mut_ptr(),
                        lbs.as_mut_ptr(),
                        TEXTOID as Oid,
                        -1,
                        false,
                        TYPALIGN_INT as c_char,
                    )),
                    false,
                    true,
                );
            } else {
                assign_simple_var(estate, var, 0 as Datum, true, false);
            }
        }

        PLPGSQL_PROMISE_TG_EVENT => {
            if (*estate).evtrigdata.is_null() {
                elog!(
                    ERROR,
                    "event trigger promise is not in an event trigger function"
                );
            }
            assign_text_var(estate, var, (*(*estate).evtrigdata).event);
        }

        PLPGSQL_PROMISE_TG_TAG => {
            if (*estate).evtrigdata.is_null() {
                elog!(
                    ERROR,
                    "event trigger promise is not in an event trigger function"
                );
            }
            assign_text_var(estate, var, GetCommandTagName((*(*estate).evtrigdata).tag));
        }

        _ => {
            elog!(
                ERROR,
                "unrecognized promise type: %d",
                (*var).promise as c_int
            );
        }
    }

    MemoryContextSwitchTo(oldcontext);
}

/*
 * Create a memory context for statement-lifespan variables, if we don't
 * have one already.  It will be a child of stmt_mcontext_parent, which is
 * either the function's main context or a pushed-down outer stmt_mcontext.
 */
unsafe fn get_stmt_mcontext(estate: *mut PLpgSQL_execstate) -> MemoryContext {
    if (*estate).stmt_mcontext.is_null() {
        (*estate).stmt_mcontext = AllocSetContextCreate(
            (*estate).stmt_mcontext_parent,
            c"PLpgSQL per-statement data",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
    }
    (*estate).stmt_mcontext
}

/*
 * Push down the current stmt_mcontext so that called statements won't use it.
 * This is needed by statements that have statement-lifespan data and need to
 * preserve it across some inner statements.  The caller should eventually do
 * pop_stmt_mcontext().
 */
unsafe fn push_stmt_mcontext(estate: *mut PLpgSQL_execstate) {
    /* Should have done get_stmt_mcontext() first */
    Assert!(!(*estate).stmt_mcontext.is_null());
    /* Assert we've not messed up the stack linkage */
    Assert!(MemoryContextGetParent((*estate).stmt_mcontext) == (*estate).stmt_mcontext_parent);
    /* Push it down to become the parent of any nested stmt mcontext */
    (*estate).stmt_mcontext_parent = (*estate).stmt_mcontext;
    /* And make it not available for use directly */
    (*estate).stmt_mcontext = null_mut();
}

/*
 * Undo push_stmt_mcontext().  We assume this is done just before or after
 * resetting the caller's stmt_mcontext; since that action will also delete
 * any child contexts, there's no need to explicitly delete whatever context
 * might currently be estate->stmt_mcontext.
 */
unsafe fn pop_stmt_mcontext(estate: *mut PLpgSQL_execstate) {
    /* We need only pop the stack */
    (*estate).stmt_mcontext = (*estate).stmt_mcontext_parent;
    (*estate).stmt_mcontext_parent = MemoryContextGetParent((*estate).stmt_mcontext);
}

/*
 * Subroutine for exec_stmt_block: does any condition in the condition list
 * match the current exception?
 */
#[allow(clippy::if_same_then_else)] /* (pe2) the C's three tests, each returning true, kept as the C has them */
unsafe fn exception_matches_conditions(
    edata: *mut ErrorData,
    mut cond: *mut PLpgSQL_condition,
) -> bool {
    while !cond.is_null() {
        let sqlerrstate: c_int = (*cond).sqlerrstate;

        /*
         * OTHERS matches everything *except* query-canceled and
         * assert-failure.  If you're foolish enough, you can match those
         * explicitly.
         */
        if sqlerrstate == PLPGSQL_OTHERS {
            if (*edata).sqlerrcode != ERRCODE_QUERY_CANCELED
                && (*edata).sqlerrcode != ERRCODE_ASSERT_FAILURE
            {
                return true;
            }
        }
        /* Exact match? */
        else if (*edata).sqlerrcode == sqlerrstate {
            return true;
        }
        /* Category match? */
        else if ERRCODE_IS_CATEGORY(sqlerrstate)
            && ERRCODE_TO_CATEGORY((*edata).sqlerrcode) == sqlerrstate
        {
            return true;
        }
        cond = (*cond).next;
    }
    false
}

/* ----------
 * exec_toplevel_block			Execute the toplevel block
 *
 * This is intentionally equivalent to executing exec_stmts() with a
 * list consisting of the one statement.  One tiny difference is that
 * we do not bother to save the entry value of estate->err_stmt;
 * that's assumed to be NULL.
 * ----------
 */
unsafe fn exec_toplevel_block(
    estate: *mut PLpgSQL_execstate,
    block: *mut PLpgSQL_stmt_block,
) -> c_int {
    let rc: c_int;

    (*estate).err_stmt = block as *mut PLpgSQL_stmt;

    /* Let the plugin know that we are about to execute this statement */
    if !(*plpgsql_plugin_ptr).is_null() && (**plpgsql_plugin_ptr).stmt_beg.is_some() {
        ((**plpgsql_plugin_ptr).stmt_beg.unwrap_unchecked())(estate, block as *mut PLpgSQL_stmt);
    }

    CHECK_FOR_INTERRUPTS();

    rc = exec_stmt_block(estate, block);

    /* Let the plugin know that we have finished executing this statement */
    if !(*plpgsql_plugin_ptr).is_null() && (**plpgsql_plugin_ptr).stmt_end.is_some() {
        ((**plpgsql_plugin_ptr).stmt_end.unwrap_unchecked())(estate, block as *mut PLpgSQL_stmt);
    }

    (*estate).err_stmt = null_mut();

    rc
}

/* ----------
 * exec_stmt_block			Execute a block of statements
 * ----------
 */
unsafe fn exec_stmt_block(estate: *mut PLpgSQL_execstate, block: *mut PLpgSQL_stmt_block) -> c_int {
    pg_func!(exec_stmt_block);
    let mut rc: c_int = -1; /* volatile in the C */
    let mut i: c_int;

    /*
     * First initialize all variables declared in this block
     */
    (*estate).err_text = c"during statement block local variable initialization".as_ptr(); /* gettext_noop */

    i = 0;
    while i < (*block).n_initvars {
        let n: c_int = *(*block).initvarnos.add(i as usize);
        let datum: *mut PLpgSQL_datum = *(*estate).datums.add(n as usize);

        /*
         * The set of dtypes handled here must match plpgsql_add_initdatums().
         *
         * Note that we currently don't support promise datums within blocks,
         * only at a function's outermost scope, so we needn't handle those
         * here.
         *
         * Since RECFIELD isn't a supported case either, it's okay to cast the
         * PLpgSQL_datum to PLpgSQL_variable.
         */
        (*estate).err_var = datum as *mut PLpgSQL_variable;

        match (*datum).dtype {
            PLPGSQL_DTYPE_VAR => {
                let var: *mut PLpgSQL_var = datum as *mut PLpgSQL_var;

                /*
                 * Free any old value, in case re-entering block, and
                 * initialize to NULL
                 */
                assign_simple_var(estate, var, 0 as Datum, true, false);

                if (*var).default_val.is_null() {
                    /*
                     * If needed, give the datatype a chance to reject
                     * NULLs, by assigning a NULL to the variable.  We
                     * claim the value is of type UNKNOWN, not the var's
                     * datatype, else coercion will be skipped.
                     */
                    if (*(*var).datatype).typtype == TYPTYPE_DOMAIN as c_char {
                        exec_assign_value(
                            estate,
                            var as *mut PLpgSQL_datum,
                            0 as Datum,
                            true,
                            UNKNOWNOID as Oid,
                            -1,
                        );
                    }

                    /* parser should have rejected NOT NULL */
                    Assert!(!(*var).notnull);
                } else {
                    exec_assign_expr(estate, var as *mut PLpgSQL_datum, (*var).default_val);
                }
            }

            PLPGSQL_DTYPE_REC => {
                let rec: *mut PLpgSQL_rec = datum as *mut PLpgSQL_rec;

                /*
                 * Deletion of any existing object will be handled during
                 * the assignments below, and in some cases it's more
                 * efficient for us not to get rid of it beforehand.
                 */
                if (*rec).default_val.is_null() {
                    /*
                     * If needed, give the datatype a chance to reject
                     * NULLs, by assigning a NULL to the variable.
                     */
                    exec_move_row(estate, rec as *mut PLpgSQL_variable, null_mut(), null_mut());

                    /* parser should have rejected NOT NULL */
                    Assert!(!(*rec).notnull);
                } else {
                    exec_assign_expr(estate, rec as *mut PLpgSQL_datum, (*rec).default_val);
                }
            }

            _ => {
                elog!(ERROR, "unrecognized dtype: %d", (*datum).dtype as c_int);
            }
        }
        i += 1;
    }

    (*estate).err_var = null_mut();

    if !(*block).exceptions.is_null() {
        /*
         * Execute the statements in the block's body inside a sub-transaction
         */
        let oldcontext: MemoryContext = CurrentMemoryContext;
        let oldowner: ResourceOwner = CurrentResourceOwner;
        let old_eval_econtext: *mut ExprContext = (*estate).eval_econtext;
        let save_cur_error: *mut ErrorData = (*estate).cur_error;
        let stmt_mcontext: MemoryContext;

        (*estate).err_text = c"during statement block entry".as_ptr(); /* gettext_noop */

        /*
         * We will need a stmt_mcontext to hold the error data if an error
         * occurs.  It seems best to force it to exist before entering the
         * subtransaction, so that we reduce the risk of out-of-memory during
         * error recovery, and because this greatly simplifies restoring the
         * stmt_mcontext stack to the correct state after an error.  We can
         * ameliorate the cost of this by allowing the called statements to
         * use this mcontext too; so we don't push it down here.
         */
        stmt_mcontext = get_stmt_mcontext(estate);

        BeginInternalSubTransaction(null());
        /* Want to run statements inside function's memory context */
        MemoryContextSwitchTo(oldcontext);

        let mut pg_try = PG_TRY(|| {
            /*
             * We need to run the block's statements with a new eval_econtext
             * that belongs to the current subtransaction; if we try to use
             * the outer econtext then ExprContext shutdown callbacks will be
             * called at the wrong times.
             */
            plpgsql_create_econtext(estate);

            (*estate).err_text = null();

            /* Run the block's statements */
            rc = exec_stmts(estate, (*block).body);

            (*estate).err_text = c"during statement block exit".as_ptr(); /* gettext_noop */

            /*
             * If the block ended with RETURN, we may need to copy the return
             * value out of the subtransaction eval_context.  We can avoid a
             * physical copy if the value happens to be a R/W expanded object.
             */
            if rc == PLPGSQL_RC_RETURN as c_int && !(*estate).retisset && !(*estate).retisnull {
                let mut resTypLen: int16 = 0; /* uninitialized in the C */
                let mut resTypByVal: bool = false; /* uninitialized in the C */

                get_typlenbyval((*estate).rettype, &raw mut resTypLen, &raw mut resTypByVal);
                (*estate).retval = datumTransfer((*estate).retval, resTypByVal, resTypLen as c_int);
            }

            /* Commit the inner transaction, return to outer xact context */
            ReleaseCurrentSubTransaction();
            MemoryContextSwitchTo(oldcontext);
            CurrentResourceOwner = oldowner;

            /* Assert that the stmt_mcontext stack is unchanged */
            Assert!(stmt_mcontext == (*estate).stmt_mcontext);

            /*
             * Revert to outer eval_econtext.  (The inner one was
             * automatically cleaned up during subxact exit.)
             */
            (*estate).eval_econtext = old_eval_econtext;
        });
        if PG_CATCH(&mut pg_try) {
            let edata: *mut ErrorData;
            let mut e: *mut ListCell;

            (*estate).err_text = c"during exception cleanup".as_ptr(); /* gettext_noop */

            /* Save error info in our stmt_mcontext */
            MemoryContextSwitchTo(stmt_mcontext);
            edata = CopyErrorData();
            FlushErrorState();

            /* Abort the inner transaction */
            RollbackAndReleaseCurrentSubTransaction();
            MemoryContextSwitchTo(oldcontext);
            CurrentResourceOwner = oldowner;

            /*
             * Set up the stmt_mcontext stack as though we had restored our
             * previous state and then done push_stmt_mcontext().  The push is
             * needed so that statements in the exception handler won't
             * clobber the error data that's in our stmt_mcontext.
             */
            (*estate).stmt_mcontext_parent = stmt_mcontext;
            (*estate).stmt_mcontext = null_mut();

            /*
             * Now we can delete any nested stmt_mcontexts that might have
             * been created as children of ours.  (Note: we do not immediately
             * release any statement-lifespan data that might have been left
             * behind in stmt_mcontext itself.  We could attempt that by doing
             * a MemoryContextReset on it before collecting the error data
             * above, but it seems too risky to do any significant amount of
             * work before collecting the error.)
             */
            MemoryContextDeleteChildren(stmt_mcontext);

            /* Revert to outer eval_econtext */
            (*estate).eval_econtext = old_eval_econtext;

            /*
             * Must clean up the econtext too.  However, any tuple table made
             * in the subxact will have been thrown away by SPI during subxact
             * abort, so we don't need to (and mustn't try to) free the
             * eval_tuptable.
             */
            (*estate).eval_tuptable = null_mut();
            exec_eval_cleanup(estate);

            /* Look for a matching exception handler */
            foreach!(e, (*(*block).exceptions).exc_list, {
                let exception: *mut PLpgSQL_exception = *lfirst(e) as *mut PLpgSQL_exception;

                if exception_matches_conditions(edata, (*exception).conditions) {
                    /*
                     * Initialize the magic SQLSTATE and SQLERRM variables for
                     * the exception block; this also frees values from any
                     * prior use of the same exception. We needn't do this
                     * until we have found a matching exception.
                     */
                    let state_var: *mut PLpgSQL_var;
                    let errm_var: *mut PLpgSQL_var;

                    state_var = *(*estate)
                        .datums
                        .add((*(*block).exceptions).sqlstate_varno as usize)
                        as *mut PLpgSQL_var;
                    errm_var = *(*estate)
                        .datums
                        .add((*(*block).exceptions).sqlerrm_varno as usize)
                        as *mut PLpgSQL_var;

                    assign_text_var(estate, state_var, unpack_sql_state((*edata).sqlerrcode));
                    assign_text_var(estate, errm_var, (*edata).message);

                    /*
                     * Also set up cur_error so the error data is accessible
                     * inside the handler.
                     */
                    (*estate).cur_error = edata;

                    (*estate).err_text = null();

                    rc = exec_stmts(estate, (*exception).action);

                    break;
                }
            });

            /*
             * Restore previous state of cur_error, whether or not we executed
             * a handler.  This is needed in case an error got thrown from
             * some inner block's exception handler.
             */
            (*estate).cur_error = save_cur_error;

            /* If no match found, re-throw the error */
            if e.is_null() {
                ReThrowError(edata);
            }

            /* Restore stmt_mcontext stack and release the error data */
            pop_stmt_mcontext(estate);
            MemoryContextReset(stmt_mcontext);
        }
        PG_END_TRY(pg_try);

        Assert!(save_cur_error == (*estate).cur_error);
    } else {
        /*
         * Just execute the statements in the block's body
         */
        (*estate).err_text = null();

        rc = exec_stmts(estate, (*block).body);
    }

    (*estate).err_text = null();

    /*
     * Handle the return code.  This is intentionally different from
     * LOOP_RC_PROCESSING(): CONTINUE never matches a block, and EXIT matches
     * a block only if there is a label match.
     */
    match rc as c_uint {
        PLPGSQL_RC_OK | PLPGSQL_RC_RETURN | PLPGSQL_RC_CONTINUE => {
            return rc;
        }

        PLPGSQL_RC_EXIT => {
            if (*estate).exitlabel.is_null() {
                return PLPGSQL_RC_EXIT as c_int;
            }
            if (*block).label.is_null() {
                return PLPGSQL_RC_EXIT as c_int;
            }
            if strcmp((*block).label, (*estate).exitlabel) != 0 {
                return PLPGSQL_RC_EXIT as c_int;
            }
            (*estate).exitlabel = null_mut();
            return PLPGSQL_RC_OK as c_int;
        }

        _ => {
            elog!(ERROR, "unrecognized rc: %d", rc);
        }
    }

    /* return PLPGSQL_RC_OK; (unreachable: every arm above returns or raises) */
}

/* ----------
 * exec_stmts			Iterate over a list of statements
 *				as long as their return code is OK
 * ----------
 */
unsafe fn exec_stmts(estate: *mut PLpgSQL_execstate, stmts: *mut List) -> c_int {
    pg_func!(exec_stmts);
    let save_estmt: *mut PLpgSQL_stmt = (*estate).err_stmt;
    let mut s: *mut ListCell;

    if stmts.is_null() {
        /*
         * Ensure we do a CHECK_FOR_INTERRUPTS() even though there is no
         * statement.  This prevents hangup in a tight loop if, for instance,
         * there is a LOOP construct with an empty body.
         */
        CHECK_FOR_INTERRUPTS();
        return PLPGSQL_RC_OK as c_int;
    }

    foreach!(s, stmts, {
        let stmt: *mut PLpgSQL_stmt = *lfirst(s) as *mut PLpgSQL_stmt;
        let rc: c_int;

        (*estate).err_stmt = stmt;

        /* Let the plugin know that we are about to execute this statement */
        if !(*plpgsql_plugin_ptr).is_null() && (**plpgsql_plugin_ptr).stmt_beg.is_some() {
            ((**plpgsql_plugin_ptr).stmt_beg.unwrap_unchecked())(estate, stmt);
        }

        CHECK_FOR_INTERRUPTS();

        match (*stmt).cmd_type {
            PLPGSQL_STMT_BLOCK => {
                rc = exec_stmt_block(estate, stmt as *mut PLpgSQL_stmt_block);
            }

            PLPGSQL_STMT_ASSIGN => {
                rc = exec_stmt_assign(estate, stmt as *mut PLpgSQL_stmt_assign);
            }

            PLPGSQL_STMT_PERFORM => {
                rc = exec_stmt_perform(estate, stmt as *mut PLpgSQL_stmt_perform);
            }

            PLPGSQL_STMT_CALL => {
                rc = exec_stmt_call(estate, stmt as *mut PLpgSQL_stmt_call);
            }

            PLPGSQL_STMT_GETDIAG => {
                rc = exec_stmt_getdiag(estate, stmt as *mut PLpgSQL_stmt_getdiag);
            }

            PLPGSQL_STMT_IF => {
                rc = exec_stmt_if(estate, stmt as *mut PLpgSQL_stmt_if);
            }

            PLPGSQL_STMT_CASE => {
                rc = exec_stmt_case(estate, stmt as *mut PLpgSQL_stmt_case);
            }

            PLPGSQL_STMT_LOOP => {
                rc = exec_stmt_loop(estate, stmt as *mut PLpgSQL_stmt_loop);
            }

            PLPGSQL_STMT_WHILE => {
                rc = exec_stmt_while(estate, stmt as *mut PLpgSQL_stmt_while);
            }

            PLPGSQL_STMT_FORI => {
                rc = exec_stmt_fori(estate, stmt as *mut PLpgSQL_stmt_fori);
            }

            PLPGSQL_STMT_FORS => {
                rc = exec_stmt_fors(estate, stmt as *mut PLpgSQL_stmt_fors);
            }

            PLPGSQL_STMT_FORC => {
                rc = exec_stmt_forc(estate, stmt as *mut PLpgSQL_stmt_forc);
            }

            PLPGSQL_STMT_FOREACH_A => {
                rc = exec_stmt_foreach_a(estate, stmt as *mut PLpgSQL_stmt_foreach_a);
            }

            PLPGSQL_STMT_EXIT => {
                rc = exec_stmt_exit(estate, stmt as *mut PLpgSQL_stmt_exit);
            }

            PLPGSQL_STMT_RETURN => {
                rc = exec_stmt_return(estate, stmt as *mut PLpgSQL_stmt_return);
            }

            PLPGSQL_STMT_RETURN_NEXT => {
                rc = exec_stmt_return_next(estate, stmt as *mut PLpgSQL_stmt_return_next);
            }

            PLPGSQL_STMT_RETURN_QUERY => {
                rc = exec_stmt_return_query(estate, stmt as *mut PLpgSQL_stmt_return_query);
            }

            PLPGSQL_STMT_RAISE => {
                rc = exec_stmt_raise(estate, stmt as *mut PLpgSQL_stmt_raise);
            }

            PLPGSQL_STMT_ASSERT => {
                rc = exec_stmt_assert(estate, stmt as *mut PLpgSQL_stmt_assert);
            }

            PLPGSQL_STMT_EXECSQL => {
                rc = exec_stmt_execsql(estate, stmt as *mut PLpgSQL_stmt_execsql);
            }

            PLPGSQL_STMT_DYNEXECUTE => {
                rc = exec_stmt_dynexecute(estate, stmt as *mut PLpgSQL_stmt_dynexecute);
            }

            PLPGSQL_STMT_DYNFORS => {
                rc = exec_stmt_dynfors(estate, stmt as *mut PLpgSQL_stmt_dynfors);
            }

            PLPGSQL_STMT_OPEN => {
                rc = exec_stmt_open(estate, stmt as *mut PLpgSQL_stmt_open);
            }

            PLPGSQL_STMT_FETCH => {
                rc = exec_stmt_fetch(estate, stmt as *mut PLpgSQL_stmt_fetch);
            }

            PLPGSQL_STMT_CLOSE => {
                rc = exec_stmt_close(estate, stmt as *mut PLpgSQL_stmt_close);
            }

            PLPGSQL_STMT_COMMIT => {
                rc = exec_stmt_commit(estate, stmt as *mut PLpgSQL_stmt_commit);
            }

            PLPGSQL_STMT_ROLLBACK => {
                rc = exec_stmt_rollback(estate, stmt as *mut PLpgSQL_stmt_rollback);
            }

            _ => {
                /* point err_stmt to parent, since this one seems corrupt */
                (*estate).err_stmt = save_estmt;
                elog!(
                    ERROR,
                    "unrecognized cmd_type: %d",
                    (*stmt).cmd_type as c_int
                );
                /* rc = -1;		keep compiler quiet */
            }
        }

        /* Let the plugin know that we have finished executing this statement */
        if !(*plpgsql_plugin_ptr).is_null() && (**plpgsql_plugin_ptr).stmt_end.is_some() {
            ((**plpgsql_plugin_ptr).stmt_end.unwrap_unchecked())(estate, stmt);
        }

        if rc != PLPGSQL_RC_OK as c_int {
            (*estate).err_stmt = save_estmt;
            return rc;
        }
    }); /* end of loop over statements */

    (*estate).err_stmt = save_estmt;
    PLPGSQL_RC_OK as c_int
}

/* ----------
 * exec_stmt_assign			Evaluate an expression and
 *					put the result into a variable.
 * ----------
 */
unsafe fn exec_stmt_assign(
    estate: *mut PLpgSQL_execstate,
    stmt: *mut PLpgSQL_stmt_assign,
) -> c_int {
    Assert!((*stmt).varno >= 0);

    exec_assign_expr(
        estate,
        *(*estate).datums.add((*stmt).varno as usize),
        (*stmt).expr,
    );

    PLPGSQL_RC_OK as c_int
}

/* ----------
 * exec_stmt_perform		Evaluate query and discard result (but set
 *							FOUND depending on whether at least one row
 *							was returned).
 * ----------
 */
unsafe fn exec_stmt_perform(
    estate: *mut PLpgSQL_execstate,
    stmt: *mut PLpgSQL_stmt_perform,
) -> c_int {
    let expr: *mut PLpgSQL_expr = (*stmt).expr;

    let _ = exec_run_select(estate, expr, 0, null_mut());
    exec_set_found(estate, (*estate).eval_processed != 0);
    exec_eval_cleanup(estate);

    PLPGSQL_RC_OK as c_int
}

/*
 * exec_stmt_call
 *
 * NOTE: this is used for both CALL and DO statements.
 */
unsafe fn exec_stmt_call(estate: *mut PLpgSQL_execstate, stmt: *mut PLpgSQL_stmt_call) -> c_int {
    pg_func!(exec_stmt_call);
    let expr: *mut PLpgSQL_expr = (*stmt).expr;
    let before_lxid: LocalTransactionId;
    let after_lxid: LocalTransactionId;
    let paramLI: ParamListInfo;
    let mut options: SPIExecuteOptions = zeroed(); /* uninitialized in the C; memset below */
    let rc: c_int;

    /*
     * Make a plan if we don't have one already.
     */
    if (*expr).plan.is_null() {
        exec_prepare_plan(estate, expr, 0);
    }

    /*
     * A CALL or DO can never be a simple expression.
     */
    Assert!((*expr).expr_simple_expr.is_null());

    /*
     * Also construct a DTYPE_ROW datum representing the plpgsql variables
     * associated with the procedure's output arguments.  Then we can use
     * exec_move_row() to do the assignments.
     */
    if (*stmt).is_call && (*stmt).target.is_null() {
        (*stmt).target = make_callstmt_target(estate, expr);
    }

    paramLI = setup_param_list(estate, expr);

    before_lxid = (*MyProc).vxid.lxid;

    /*
     * If we have a procedure-lifespan resowner, use that to hold the refcount
     * for the plan.  This avoids refcount leakage complaints if the called
     * procedure ends the current transaction.
     *
     * Also, tell SPI to allow non-atomic execution.
     */
    memset((&raw mut options).cast(), 0, size_of::<SPIExecuteOptions>());
    options.params = paramLI;
    options.read_only = (*estate).readonly_func;
    options.allow_nonatomic = true;
    options.owner = (*estate).procedure_resowner;

    rc = SPI_execute_plan_extended((*expr).plan, &raw const options);

    if rc < 0 {
        elog!(
            ERROR,
            "SPI_execute_plan_extended failed executing query \"%s\": %s",
            (*expr).query,
            SPI_result_code_string(rc)
        );
    }

    after_lxid = (*MyProc).vxid.lxid;

    if before_lxid != after_lxid {
        /*
         * If we are in a new transaction after the call, we need to build new
         * simple-expression infrastructure.
         */
        (*estate).simple_eval_estate = null_mut();
        (*estate).simple_eval_resowner = null_mut();
        plpgsql_create_econtext(estate);
    }

    /*
     * Check result rowcount; if there's one row, assign procedure's output
     * values back to the appropriate variables.
     */
    if SPI_processed == 1 {
        let tuptab: *mut SPITupleTable = SPI_tuptable;

        if !(*stmt).is_call {
            elog!(ERROR, "DO statement returned a row");
        }

        exec_move_row(estate, (*stmt).target, *(*tuptab).vals, (*tuptab).tupdesc);
    } else if SPI_processed > 1 {
        elog!(ERROR, "procedure call returned more than one row");
    }

    exec_eval_cleanup(estate);
    SPI_freetuptable(SPI_tuptable);

    PLPGSQL_RC_OK as c_int
}

/*
 * We construct a DTYPE_ROW datum representing the plpgsql variables
 * associated with the procedure's output arguments.  Then we can use
 * exec_move_row() to do the assignments.
 */
unsafe fn make_callstmt_target(
    estate: *mut PLpgSQL_execstate,
    expr: *mut PLpgSQL_expr,
) -> *mut PLpgSQL_variable {
    pg_func!(make_callstmt_target);
    let cplan: *mut CachedPlan;
    let pstmt: *mut PlannedStmt;
    let stmt: *mut CallStmt;
    let funcexpr: *mut FuncExpr;
    let func_tuple: HeapTuple;
    let mut argtypes: *mut Oid = null_mut(); /* uninitialized in the C */
    let mut argnames: *mut *mut c_char = null_mut(); /* uninitialized in the C */
    let mut argmodes: *mut c_char = null_mut(); /* uninitialized in the C */
    let numargs: c_int;
    let oldcontext: MemoryContext;
    let row: *mut PLpgSQL_row;
    let mut nfields: c_int;
    let mut i: c_int;

    /* Use eval_mcontext for any cruft accumulated here */
    oldcontext = MemoryContextSwitchTo(get_eval_mcontext(estate));

    /*
     * Get the parsed CallStmt, and look up the called procedure.  We use
     * SPI_plan_get_cached_plan to cover the edge case where expr->plan is
     * already stale and needs to be updated.
     */
    cplan = SPI_plan_get_cached_plan((*expr).plan);
    if cplan.is_null() || list_length((*cplan).stmt_list) != 1 {
        elog!(ERROR, "query for CALL statement is not a CallStmt");
    }
    pstmt = linitial_node::<PlannedStmt>(T_PlannedStmt, (*cplan).stmt_list);
    stmt = (*pstmt).utilityStmt as *mut CallStmt;
    if stmt.is_null() || !IsA(stmt, T_CallStmt) {
        elog!(ERROR, "query for CALL statement is not a CallStmt");
    }

    funcexpr = (*stmt).funcexpr;

    func_tuple = SearchSysCache1(PROCOID as c_int, ObjectIdGetDatum((*funcexpr).funcid));
    if !HeapTupleIsValid(func_tuple) {
        elog!(
            ERROR,
            "cache lookup failed for function %u",
            (*funcexpr).funcid
        );
    }

    /*
     * Get the argument names and modes, so that we can deliver on-point error
     * messages when something is wrong.
     */
    numargs = get_func_arg_info(
        func_tuple,
        &raw mut argtypes,
        &raw mut argnames,
        &raw mut argmodes,
    );

    ReleaseSysCache(func_tuple);

    /*
     * Begin constructing row Datum; keep it in fn_cxt so it's adequately
     * long-lived.
     */
    MemoryContextSwitchTo((*(*estate).func).fn_cxt);

    row = palloc0_object::<PLpgSQL_row>();
    (*row).dtype = PLPGSQL_DTYPE_ROW;
    (*row).refname = c"(unnamed row)".as_ptr() as *mut c_char;
    (*row).lineno = -1;
    (*row).varnos = palloc_array::<c_int>(numargs as Size);

    MemoryContextSwitchTo(get_eval_mcontext(estate));

    /*
     * Examine procedure's argument list.  Each output arg position should be
     * an unadorned plpgsql variable (Datum), which we can insert into the row
     * Datum.
     */
    nfields = 0;
    i = 0;
    while i < numargs {
        if !argmodes.is_null()
            && (*argmodes.add(i as usize) == PROARGMODE_INOUT as c_char
                || *argmodes.add(i as usize) == PROARGMODE_OUT as c_char)
        {
            let n: *mut Node = list_nth((*stmt).outargs, nfields) as *mut Node;

            if IsA(n, T_Param) {
                let param: *mut Param = n as *mut Param;
                let dno: c_int;

                /* paramid is offset by 1 (see make_datum_param()) */
                dno = (*param).paramid.wrapping_sub(1);
                /* must check assignability now, because grammar can't */
                exec_check_assignable(estate, dno);
                *(*row).varnos.add(nfields as usize) = dno;
                nfields += 1;
            } else {
                /* report error using parameter name, if available */
                if !argnames.is_null()
                    && !(*argnames.add(i as usize)).is_null()
                    && *(*argnames.add(i as usize)) != 0
                {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!(
                            "procedure parameter \"%s\" is an output parameter but corresponding argument is not writable",
                            *argnames.add(i as usize)
                        )
                    );
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!(
                            "procedure parameter %d is an output parameter but corresponding argument is not writable",
                            i + 1
                        )
                    );
                }
            }
        }
        i += 1;
    }

    Assert!(nfields == list_length((*stmt).outargs));

    (*row).nfields = nfields;

    ReleaseCachedPlan(cplan, CurrentResourceOwner);

    MemoryContextSwitchTo(oldcontext);

    row as *mut PLpgSQL_variable
}

/* ----------
 * exec_stmt_getdiag					Put internal PG information into
 *										specified variables.
 * ----------
 */
unsafe fn exec_stmt_getdiag(
    estate: *mut PLpgSQL_execstate,
    stmt: *mut PLpgSQL_stmt_getdiag,
) -> c_int {
    pg_func!(exec_stmt_getdiag);
    let mut lc: *mut ListCell;

    /*
     * GET STACKED DIAGNOSTICS is only valid inside an exception handler.
     *
     * Note: we trust the grammar to have disallowed the relevant item kinds
     * if not is_stacked, otherwise we'd dump core below.
     */
    if (*stmt).is_stacked && (*estate).cur_error.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_STACKED_DIAGNOSTICS_ACCESSED_WITHOUT_ACTIVE_HANDLER),
            errmsg!("GET STACKED DIAGNOSTICS cannot be used outside an exception handler")
        );
    }

    foreach!(lc, (*stmt).diag_items, {
        let diag_item: *mut PLpgSQL_diag_item = *lfirst(lc) as *mut PLpgSQL_diag_item;
        let var: *mut PLpgSQL_datum = *(*estate).datums.add((*diag_item).target as usize);

        match (*diag_item).kind {
            PLPGSQL_GETDIAG_ROW_COUNT => {
                exec_assign_value(
                    estate,
                    var,
                    UInt64GetDatum((*estate).eval_processed),
                    false,
                    INT8OID as Oid,
                    -1,
                );
            }

            PLPGSQL_GETDIAG_ROUTINE_OID => {
                exec_assign_value(
                    estate,
                    var,
                    ObjectIdGetDatum((*(*estate).func).fn_oid),
                    false,
                    OIDOID as Oid,
                    -1,
                );
            }

            PLPGSQL_GETDIAG_ERROR_CONTEXT => {
                exec_assign_c_string(estate, var, (*(*estate).cur_error).context);
            }

            PLPGSQL_GETDIAG_ERROR_DETAIL => {
                exec_assign_c_string(estate, var, (*(*estate).cur_error).detail);
            }

            PLPGSQL_GETDIAG_ERROR_HINT => {
                exec_assign_c_string(estate, var, (*(*estate).cur_error).hint);
            }

            PLPGSQL_GETDIAG_RETURNED_SQLSTATE => {
                exec_assign_c_string(
                    estate,
                    var,
                    unpack_sql_state((*(*estate).cur_error).sqlerrcode),
                );
            }

            PLPGSQL_GETDIAG_COLUMN_NAME => {
                exec_assign_c_string(estate, var, (*(*estate).cur_error).column_name);
            }

            PLPGSQL_GETDIAG_CONSTRAINT_NAME => {
                exec_assign_c_string(estate, var, (*(*estate).cur_error).constraint_name);
            }

            PLPGSQL_GETDIAG_DATATYPE_NAME => {
                exec_assign_c_string(estate, var, (*(*estate).cur_error).datatype_name);
            }

            PLPGSQL_GETDIAG_MESSAGE_TEXT => {
                exec_assign_c_string(estate, var, (*(*estate).cur_error).message);
            }

            PLPGSQL_GETDIAG_TABLE_NAME => {
                exec_assign_c_string(estate, var, (*(*estate).cur_error).table_name);
            }

            PLPGSQL_GETDIAG_SCHEMA_NAME => {
                exec_assign_c_string(estate, var, (*(*estate).cur_error).schema_name);
            }

            PLPGSQL_GETDIAG_CONTEXT => {
                let contextstackstr: *mut c_char;
                let oldcontext: MemoryContext;

                /* Use eval_mcontext for short-lived string */
                oldcontext = MemoryContextSwitchTo(get_eval_mcontext(estate));
                contextstackstr = GetErrorContextStack();
                MemoryContextSwitchTo(oldcontext);

                exec_assign_c_string(estate, var, contextstackstr);
            }

            _ => {
                elog!(
                    ERROR,
                    "unrecognized diagnostic item kind: %d",
                    (*diag_item).kind as c_int
                );
            }
        }
    });

    exec_eval_cleanup(estate);

    PLPGSQL_RC_OK as c_int
}

/* ----------
 * exec_stmt_if				Evaluate a bool expression and
 *					execute the true or false body
 *					conditionally.
 * ----------
 */
unsafe fn exec_stmt_if(estate: *mut PLpgSQL_execstate, stmt: *mut PLpgSQL_stmt_if) -> c_int {
    let mut value: bool;
    let mut isnull: bool = false; /* uninitialized in the C */
    let mut lc: *mut ListCell;

    value = exec_eval_boolean(estate, (*stmt).cond, &raw mut isnull);
    exec_eval_cleanup(estate);
    if !isnull && value {
        return exec_stmts(estate, (*stmt).then_body);
    }

    foreach!(lc, (*stmt).elsif_list, {
        let elif: *mut PLpgSQL_if_elsif = *lfirst(lc) as *mut PLpgSQL_if_elsif;

        value = exec_eval_boolean(estate, (*elif).cond, &raw mut isnull);
        exec_eval_cleanup(estate);
        if !isnull && value {
            return exec_stmts(estate, (*elif).stmts);
        }
    });

    exec_stmts(estate, (*stmt).else_body)
}

/*-----------
 * exec_stmt_case
 *-----------
 */
unsafe fn exec_stmt_case(estate: *mut PLpgSQL_execstate, stmt: *mut PLpgSQL_stmt_case) -> c_int {
    pg_func!(exec_stmt_case);
    let mut t_var: *mut PLpgSQL_var = null_mut();
    let mut isnull: bool = false; /* uninitialized in the C */
    let mut l: *mut ListCell;

    if !(*stmt).t_expr.is_null() {
        /* simple case */
        let t_val: Datum;
        let mut t_typoid: Oid = InvalidOid; /* uninitialized in the C */
        let mut t_typmod: int32 = 0; /* uninitialized in the C */

        t_val = exec_eval_expr(
            estate,
            (*stmt).t_expr,
            &raw mut isnull,
            &raw mut t_typoid,
            &raw mut t_typmod,
        );

        t_var = *(*estate).datums.add((*stmt).t_varno as usize) as *mut PLpgSQL_var;

        /*
         * When expected datatype is different from real, change it. Note that
         * what we're modifying here is an execution copy of the datum, so
         * this doesn't affect the originally stored function parse tree. (In
         * theory, if the expression datatype keeps changing during execution,
         * this could cause a function-lifespan memory leak.  Doesn't seem
         * worth worrying about though.)
         */
        if (*(*t_var).datatype).typoid != t_typoid || (*(*t_var).datatype).atttypmod != t_typmod {
            (*t_var).datatype = plpgsql_build_datatype(
                t_typoid,
                t_typmod,
                (*(*estate).func).fn_input_collation,
                null_mut(),
            );
        }

        /* now we can assign to the variable */
        exec_assign_value(
            estate,
            t_var as *mut PLpgSQL_datum,
            t_val,
            isnull,
            t_typoid,
            t_typmod,
        );

        exec_eval_cleanup(estate);
    }

    /* Now search for a successful WHEN clause */
    foreach!(l, (*stmt).case_when_list, {
        let cwt: *mut PLpgSQL_case_when = *lfirst(l) as *mut PLpgSQL_case_when;
        let value: bool;

        value = exec_eval_boolean(estate, (*cwt).expr, &raw mut isnull);
        exec_eval_cleanup(estate);
        if !isnull && value {
            /* Found it */

            /* We can now discard any value we had for the temp variable */
            if !t_var.is_null() {
                assign_simple_var(estate, t_var, 0 as Datum, true, false);
            }

            /* Evaluate the statement(s), and we're done */
            return exec_stmts(estate, (*cwt).stmts);
        }
    });

    /* We can now discard any value we had for the temp variable */
    if !t_var.is_null() {
        assign_simple_var(estate, t_var, 0 as Datum, true, false);
    }

    /* SQL2003 mandates this error if there was no ELSE clause */
    if !(*stmt).have_else {
        ereport!(
            ERROR,
            errcode(ERRCODE_CASE_NOT_FOUND),
            errmsg!("case not found"),
            errhint!("CASE statement is missing ELSE part.")
        );
    }

    /* Evaluate the ELSE statements, and we're done */
    exec_stmts(estate, (*stmt).else_stmts)
}

/* ----------
 * exec_stmt_loop			Loop over statements until
 *					an exit occurs.
 * ----------
 */
#[allow(unused_assignments)] /* the C initializes rc and resets it in LOOP_RC_PROCESSING before assigning it again */
unsafe fn exec_stmt_loop(estate: *mut PLpgSQL_execstate, stmt: *mut PLpgSQL_stmt_loop) -> c_int {
    let mut rc: c_int = PLPGSQL_RC_OK as c_int;

    loop {
        rc = exec_stmts(estate, (*stmt).body);

        LOOP_RC_PROCESSING!(estate, rc, (*stmt).label, break);
    }

    rc
}

/* ----------
 * exec_stmt_while			Loop over statements as long
 *					as an expression evaluates to
 *					true or an exit occurs.
 * ----------
 */
unsafe fn exec_stmt_while(estate: *mut PLpgSQL_execstate, stmt: *mut PLpgSQL_stmt_while) -> c_int {
    let mut rc: c_int = PLPGSQL_RC_OK as c_int;

    loop {
        let value: bool;
        let mut isnull: bool = false; /* uninitialized in the C */

        value = exec_eval_boolean(estate, (*stmt).cond, &raw mut isnull);
        exec_eval_cleanup(estate);

        if isnull || !value {
            break;
        }

        rc = exec_stmts(estate, (*stmt).body);

        LOOP_RC_PROCESSING!(estate, rc, (*stmt).label, break);
    }

    rc
}

/* ----------
 * exec_stmt_fori			Iterate an integer variable
 *					from a lower to an upper value
 *					incrementing or decrementing by the BY value
 * ----------
 */
unsafe fn exec_stmt_fori(estate: *mut PLpgSQL_execstate, stmt: *mut PLpgSQL_stmt_fori) -> c_int {
    pg_func!(exec_stmt_fori);
    let var: *mut PLpgSQL_var;
    let mut value: Datum;
    let mut isnull: bool = false; /* uninitialized in the C */
    let mut valtype: Oid = InvalidOid; /* uninitialized in the C */
    let mut valtypmod: int32 = 0; /* uninitialized in the C */
    let mut loop_value: int32;
    let end_value: int32;
    let step_value: int32;
    let mut found: bool = false;
    let mut rc: c_int = PLPGSQL_RC_OK as c_int;

    var = *(*estate).datums.add((*(*stmt).var).dno as usize) as *mut PLpgSQL_var;

    /*
     * Get the value of the lower bound
     */
    value = exec_eval_expr(
        estate,
        (*stmt).lower,
        &raw mut isnull,
        &raw mut valtype,
        &raw mut valtypmod,
    );
    value = exec_cast_value(
        estate,
        value,
        &raw mut isnull,
        valtype,
        valtypmod,
        (*(*var).datatype).typoid,
        (*(*var).datatype).atttypmod,
    );
    if isnull {
        ereport!(
            ERROR,
            errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
            errmsg!("lower bound of FOR loop cannot be null")
        );
    }
    loop_value = DatumGetInt32(value);
    exec_eval_cleanup(estate);

    /*
     * Get the value of the upper bound
     */
    value = exec_eval_expr(
        estate,
        (*stmt).upper,
        &raw mut isnull,
        &raw mut valtype,
        &raw mut valtypmod,
    );
    value = exec_cast_value(
        estate,
        value,
        &raw mut isnull,
        valtype,
        valtypmod,
        (*(*var).datatype).typoid,
        (*(*var).datatype).atttypmod,
    );
    if isnull {
        ereport!(
            ERROR,
            errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
            errmsg!("upper bound of FOR loop cannot be null")
        );
    }
    end_value = DatumGetInt32(value);
    exec_eval_cleanup(estate);

    /*
     * Get the step value
     */
    if !(*stmt).step.is_null() {
        value = exec_eval_expr(
            estate,
            (*stmt).step,
            &raw mut isnull,
            &raw mut valtype,
            &raw mut valtypmod,
        );
        value = exec_cast_value(
            estate,
            value,
            &raw mut isnull,
            valtype,
            valtypmod,
            (*(*var).datatype).typoid,
            (*(*var).datatype).atttypmod,
        );
        if isnull {
            ereport!(
                ERROR,
                errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                errmsg!("BY value of FOR loop cannot be null")
            );
        }
        step_value = DatumGetInt32(value);
        exec_eval_cleanup(estate);
        if step_value <= 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("BY value of FOR loop must be greater than zero")
            );
        }
    } else {
        step_value = 1;
    }

    /*
     * Now do the loop
     */
    loop {
        /*
         * Check against upper bound
         */
        if (*stmt).reverse != 0 {
            if loop_value < end_value {
                break;
            }
        } else if loop_value > end_value {
            break;
        }

        found = true; /* looped at least once */

        /*
         * Assign current value to loop var
         */
        assign_simple_var(estate, var, Int32GetDatum(loop_value), false, false);

        /*
         * Execute the statements
         */
        rc = exec_stmts(estate, (*stmt).body);

        LOOP_RC_PROCESSING!(estate, rc, (*stmt).label, break);

        /*
         * Increase/decrease loop value, unless it would overflow, in which
         * case exit the loop.
         */
        if (*stmt).reverse != 0 {
            if loop_value < PG_INT32_MIN.wrapping_add(step_value) {
                break;
            }
            loop_value = loop_value.wrapping_sub(step_value);
        } else {
            if loop_value > PG_INT32_MAX.wrapping_sub(step_value) {
                break;
            }
            loop_value = loop_value.wrapping_add(step_value);
        }
    }

    /*
     * Set the FOUND variable to indicate the result of executing the loop
     * (namely, whether we looped one or more times). This must be set here so
     * that it does not interfere with the value of the FOUND variable inside
     * the loop processing itself.
     */
    exec_set_found(estate, found);

    rc
}

/* ----------
 * exec_stmt_fors			Execute a query, assign each
 *					tuple to a record or row and
 *					execute a group of statements
 *					for it.
 * ----------
 */
unsafe fn exec_stmt_fors(estate: *mut PLpgSQL_execstate, stmt: *mut PLpgSQL_stmt_fors) -> c_int {
    let mut portal: Portal = null_mut(); /* uninitialized in the C */
    let rc: c_int;

    /*
     * Open the implicit cursor for the statement using exec_run_select
     */
    exec_run_select(estate, (*stmt).query, 0, &raw mut portal);

    /*
     * Execute the loop
     */
    rc = exec_for_query(estate, stmt as *mut PLpgSQL_stmt_forq, portal, true);

    /*
     * Close the implicit cursor
     */
    SPI_cursor_close(portal);

    rc
}

/* ----------
 * exec_stmt_forc			Execute a loop for each row from a cursor.
 * ----------
 */
unsafe fn exec_stmt_forc(estate: *mut PLpgSQL_execstate, stmt: *mut PLpgSQL_stmt_forc) -> c_int {
    pg_func!(exec_stmt_forc);
    let curvar: *mut PLpgSQL_var;
    let mut stmt_mcontext: MemoryContext = null_mut();
    let mut curname: *mut c_char = null_mut();
    let query: *mut PLpgSQL_expr;
    let paramLI: ParamListInfo;
    let portal: Portal;
    let rc: c_int;

    /* ----------
     * Get the cursor variable and if it has an assigned name, check
     * that it's not in use currently.
     * ----------
     */
    curvar = *(*estate).datums.add((*stmt).curvar as usize) as *mut PLpgSQL_var;
    if !(*curvar).isnull {
        let oldcontext: MemoryContext;

        /* We only need stmt_mcontext to hold the cursor name string */
        stmt_mcontext = get_stmt_mcontext(estate);
        oldcontext = MemoryContextSwitchTo(stmt_mcontext);
        curname = TextDatumGetCString((*curvar).value);
        MemoryContextSwitchTo(oldcontext);

        if !SPI_cursor_find(curname).is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_CURSOR),
                errmsg!("cursor \"%s\" already in use", curname)
            );
        }
    }

    /* ----------
     * Open the cursor just like an OPEN command
     *
     * Note: parser should already have checked that statement supplies
     * args iff cursor needs them, but we check again to be safe.
     * ----------
     */
    if !(*stmt).argquery.is_null() {
        /* ----------
         * OPEN CURSOR with args.  We fake a SELECT ... INTO ...
         * statement to evaluate the args and put 'em into the
         * internal row.
         * ----------
         */
        let mut set_args: PLpgSQL_stmt_execsql = zeroed(); /* uninitialized in the C; memset below */

        if (*curvar).cursor_explicit_argrow < 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("arguments given for cursor without arguments")
            );
        }

        memset(
            (&raw mut set_args).cast(),
            0,
            size_of::<PLpgSQL_stmt_execsql>(),
        );
        set_args.cmd_type = PLPGSQL_STMT_EXECSQL;
        set_args.lineno = (*stmt).lineno;
        set_args.sqlstmt = (*stmt).argquery;
        set_args.into = true;
        /* XXX historically this has not been STRICT */
        set_args.target = *(*estate)
            .datums
            .add((*curvar).cursor_explicit_argrow as usize)
            as *mut PLpgSQL_variable;

        if exec_stmt_execsql(estate, &raw mut set_args) != PLPGSQL_RC_OK as c_int {
            elog!(ERROR, "open cursor failed during argument processing");
        }
    } else if (*curvar).cursor_explicit_argrow >= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("arguments required for cursor")
        );
    }

    query = (*curvar).cursor_explicit_expr;
    Assert!(!query.is_null());

    if (*query).plan.is_null() {
        exec_prepare_plan(estate, query, (*curvar).cursor_options);
    }

    /*
     * Set up ParamListInfo for this query
     */
    paramLI = setup_param_list(estate, query);

    /*
     * Open the cursor (the paramlist will get copied into the portal)
     */
    portal =
        SPI_cursor_open_with_paramlist(curname, (*query).plan, paramLI, (*estate).readonly_func);
    if portal.is_null() {
        elog!(
            ERROR,
            "could not open cursor: %s",
            SPI_result_code_string(SPI_result)
        );
    }

    /*
     * If cursor variable was NULL, store the generated portal name in it,
     * after verifying it's okay to assign to.
     */
    if curname.is_null() {
        exec_check_assignable(estate, (*stmt).curvar);
        assign_text_var(estate, curvar, (*portal).name);
    }

    /*
     * Clean up before entering exec_for_query
     */
    exec_eval_cleanup(estate);
    if !stmt_mcontext.is_null() {
        MemoryContextReset(stmt_mcontext);
    }

    /*
     * Execute the loop.  We can't prefetch because the cursor is accessible
     * to the user, for instance via UPDATE WHERE CURRENT OF within the loop.
     */
    rc = exec_for_query(estate, stmt as *mut PLpgSQL_stmt_forq, portal, false);

    /* ----------
     * Close portal, and restore cursor variable if it was initially NULL.
     * ----------
     */
    SPI_cursor_close(portal);

    if curname.is_null() {
        assign_simple_var(estate, curvar, 0 as Datum, true, false);
    }

    rc
}

/* ----------
 * exec_stmt_foreach_a			Loop over elements or slices of an array
 *
 * When looping over elements, the loop variable is the same type that the
 * array stores (eg: integer), when looping through slices, the loop variable
 * is an array of size and dimensions to match the size of the slice.
 * ----------
 */
unsafe fn exec_stmt_foreach_a(
    estate: *mut PLpgSQL_execstate,
    stmt: *mut PLpgSQL_stmt_foreach_a,
) -> c_int {
    pg_func!(exec_stmt_foreach_a);
    let arr: *mut ArrayType;
    let mut arrtype: Oid = InvalidOid; /* uninitialized in the C */
    let mut arrtypmod: int32 = 0; /* uninitialized in the C */
    let loop_var: *mut PLpgSQL_datum;
    let loop_var_elem_type: Oid;
    let mut found: bool = false;
    let mut rc: c_int = PLPGSQL_RC_OK as c_int;
    let stmt_mcontext: MemoryContext;
    let oldcontext: MemoryContext;
    let array_iterator: ArrayIterator;
    let iterator_result_type: Oid;
    let iterator_result_typmod: int32;
    let mut value: Datum;
    let mut isnull: bool = false; /* uninitialized in the C */

    /* get the value of the array expression */
    value = exec_eval_expr(
        estate,
        (*stmt).expr,
        &raw mut isnull,
        &raw mut arrtype,
        &raw mut arrtypmod,
    );
    if isnull {
        ereport!(
            ERROR,
            errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
            errmsg!("FOREACH expression must not be null")
        );
    }

    /*
     * Do as much as possible of the code below in stmt_mcontext, to avoid any
     * leaks from called subroutines.  We need a private stmt_mcontext since
     * we'll be calling arbitrary statement code.
     */
    stmt_mcontext = get_stmt_mcontext(estate);
    push_stmt_mcontext(estate);
    oldcontext = MemoryContextSwitchTo(stmt_mcontext);

    /* check the type of the expression - must be an array */
    if !OidIsValid(get_element_type(arrtype)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "FOREACH expression must yield an array, not type %s",
                format_type_be(arrtype)
            )
        );
    }

    /*
     * We must copy the array into stmt_mcontext, else it will disappear in
     * exec_eval_cleanup.  This is annoying, but cleanup will certainly happen
     * while running the loop body, so we have little choice.
     */
    arr = DatumGetArrayTypePCopy(value);

    /* Clean up any leftover temporary memory */
    exec_eval_cleanup(estate);

    /* Slice dimension must be less than or equal to array dimension */
    if (*stmt).slice < 0 || (*stmt).slice > ARR_NDIM(arr) {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
            errmsg!(
                "slice dimension (%d) is out of the valid range 0..%d",
                (*stmt).slice,
                ARR_NDIM(arr)
            )
        );
    }

    /* Set up the loop variable and see if it is of an array type */
    loop_var = *(*estate).datums.add((*stmt).varno as usize);
    if (*loop_var).dtype == PLPGSQL_DTYPE_REC || (*loop_var).dtype == PLPGSQL_DTYPE_ROW {
        /*
         * Record/row variable is certainly not of array type, and might not
         * be initialized at all yet, so don't try to get its type
         */
        loop_var_elem_type = InvalidOid;
    } else {
        loop_var_elem_type = get_element_type(plpgsql_exec_get_datum_type(estate, loop_var));
    }

    /*
     * Sanity-check the loop variable type.  We don't try very hard here, and
     * should not be too picky since it's possible that exec_assign_value can
     * coerce values of different types.  But it seems worthwhile to complain
     * if the array-ness of the loop variable is not right.
     */
    if (*stmt).slice > 0 && loop_var_elem_type == InvalidOid {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!("FOREACH ... SLICE loop variable must be of an array type")
        );
    }
    if (*stmt).slice == 0 && loop_var_elem_type != InvalidOid {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!("FOREACH loop variable must not be of an array type")
        );
    }

    /* Create an iterator to step through the array */
    array_iterator = array_create_iterator(arr, (*stmt).slice, null_mut());

    /* Identify iterator result type */
    if (*stmt).slice > 0 {
        /* When slicing, nominal type of result is same as array type */
        iterator_result_type = arrtype;
        iterator_result_typmod = arrtypmod;
    } else {
        /* Without slicing, results are individual array elements */
        iterator_result_type = ARR_ELEMTYPE(arr);
        iterator_result_typmod = arrtypmod;
    }

    /* Iterate over the array elements or slices */
    while array_iterate(array_iterator, &raw mut value, &raw mut isnull) {
        found = true; /* looped at least once */

        /* exec_assign_value and exec_stmts must run in the main context */
        MemoryContextSwitchTo(oldcontext);

        /* Assign current element/slice to the loop variable */
        exec_assign_value(
            estate,
            loop_var,
            value,
            isnull,
            iterator_result_type,
            iterator_result_typmod,
        );

        /* In slice case, value is temporary; must free it to avoid leakage */
        if (*stmt).slice > 0 {
            pfree(DatumGetPointer(value).cast());
        }

        /*
         * Execute the statements
         */
        rc = exec_stmts(estate, (*stmt).body);

        LOOP_RC_PROCESSING!(estate, rc, (*stmt).label, break);

        MemoryContextSwitchTo(stmt_mcontext);
    }

    /* Restore memory context state */
    MemoryContextSwitchTo(oldcontext);
    pop_stmt_mcontext(estate);

    /* Release temporary memory, including the array value */
    MemoryContextReset(stmt_mcontext);

    /*
     * Set the FOUND variable to indicate the result of executing the loop
     * (namely, whether we looped one or more times). This must be set here so
     * that it does not interfere with the value of the FOUND variable inside
     * the loop processing itself.
     */
    exec_set_found(estate, found);

    rc
}

/* ----------
 * exec_stmt_exit			Implements EXIT and CONTINUE
 *
 * This begins the process of exiting / restarting a loop.
 * ----------
 */
unsafe fn exec_stmt_exit(estate: *mut PLpgSQL_execstate, stmt: *mut PLpgSQL_stmt_exit) -> c_int {
    /*
     * If the exit / continue has a condition, evaluate it
     */
    if !(*stmt).cond.is_null() {
        let value: bool;
        let mut isnull: bool = false; /* uninitialized in the C */

        value = exec_eval_boolean(estate, (*stmt).cond, &raw mut isnull);
        exec_eval_cleanup(estate);
        if isnull || !value {
            return PLPGSQL_RC_OK as c_int;
        }
    }

    (*estate).exitlabel = (*stmt).label;
    if (*stmt).is_exit {
        PLPGSQL_RC_EXIT as c_int
    } else {
        PLPGSQL_RC_CONTINUE as c_int
    }
}

/* ----------
 * exec_stmt_return			Evaluate an expression and start
 *					returning from the function.
 *
 * Note: The result may be in the eval_mcontext.  Therefore, we must not
 * do exec_eval_cleanup while unwinding the control stack.
 * ----------
 */
unsafe fn exec_stmt_return(
    estate: *mut PLpgSQL_execstate,
    stmt: *mut PLpgSQL_stmt_return,
) -> c_int {
    pg_func!(exec_stmt_return);
    /*
     * If processing a set-returning PL/pgSQL function, the final RETURN
     * indicates that the function is finished producing tuples.  The rest of
     * the work will be done at the top level.
     */
    if (*estate).retisset {
        return PLPGSQL_RC_RETURN as c_int;
    }

    /* initialize for null result */
    (*estate).retval = 0 as Datum;
    (*estate).retisnull = true;
    (*estate).rettype = InvalidOid;

    /*
     * Special case path when the RETURN expression is a simple variable
     * reference; in particular, this path is always taken in functions with
     * one or more OUT parameters.
     *
     * This special case is especially efficient for returning variables that
     * have R/W expanded values: we can put the R/W pointer directly into
     * estate->retval, leading to transferring the value to the caller's
     * context cheaply.  If we went through exec_eval_expr we'd end up with a
     * R/O pointer.  It's okay to skip MakeExpandedObjectReadOnly here since
     * we know we won't need the variable's value within the function anymore.
     */
    if (*stmt).retvarno >= 0 {
        let retvar: *mut PLpgSQL_datum = *(*estate).datums.add((*stmt).retvarno as usize);

        match (*retvar).dtype {
            /* (Port: the C's PROMISE case falls through to VAR: an or-pattern.) */
            PLPGSQL_DTYPE_PROMISE | PLPGSQL_DTYPE_VAR => {
                if (*retvar).dtype == PLPGSQL_DTYPE_PROMISE {
                    /* fulfill promise if needed, then handle like regular var */
                    plpgsql_fulfill_promise(estate, retvar as *mut PLpgSQL_var);

                    /* pg_fallthrough; */
                }

                {
                    let var: *mut PLpgSQL_var = retvar as *mut PLpgSQL_var;

                    (*estate).retval = (*var).value;
                    (*estate).retisnull = (*var).isnull;
                    (*estate).rettype = (*(*var).datatype).typoid;

                    /*
                     * A PLpgSQL_var could not be of composite type, so
                     * conversion must fail if retistuple.  We throw a custom
                     * error mainly for consistency with historical behavior.
                     * For the same reason, we don't throw error if the result
                     * is NULL.  (Note that plpgsql_exec_trigger assumes that
                     * any non-null result has been verified to be composite.)
                     */
                    if (*estate).retistuple && !(*estate).retisnull {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_DATATYPE_MISMATCH),
                            errmsg!(
                                "cannot return non-composite value from function returning composite type"
                            )
                        );
                    }
                }
            }

            PLPGSQL_DTYPE_ROW | PLPGSQL_DTYPE_REC => {
                /* exec_eval_datum can handle these cases */
                let mut rettypmod: int32 = 0; /* uninitialized in the C */

                exec_eval_datum(
                    estate,
                    retvar,
                    &raw mut (*estate).rettype,
                    &raw mut rettypmod,
                    &raw mut (*estate).retval,
                    &raw mut (*estate).retisnull,
                );
            }

            _ => {
                elog!(ERROR, "unrecognized dtype: %d", (*retvar).dtype as c_int);
            }
        }

        return PLPGSQL_RC_RETURN as c_int;
    }

    if !(*stmt).expr.is_null() {
        let mut rettypmod: int32 = 0; /* uninitialized in the C */

        (*estate).retval = exec_eval_expr(
            estate,
            (*stmt).expr,
            &raw mut (*estate).retisnull,
            &raw mut (*estate).rettype,
            &raw mut rettypmod,
        );

        /*
         * As in the DTYPE_VAR case above, throw a custom error if a non-null,
         * non-composite value is returned in a function returning tuple.
         */
        if (*estate).retistuple && !(*estate).retisnull && !type_is_rowtype((*estate).rettype) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!("cannot return non-composite value from function returning composite type")
            );
        }

        return PLPGSQL_RC_RETURN as c_int;
    }

    /*
     * Special hack for function returning VOID: instead of NULL, return a
     * non-null VOID value.  This is of dubious importance but is kept for
     * backwards compatibility.  We don't do it for procedures, though.
     */
    if (*estate).fn_rettype == VOIDOID as Oid
        && (*(*estate).func).fn_prokind != PROKIND_PROCEDURE as c_char
    {
        (*estate).retval = 0 as Datum;
        (*estate).retisnull = false;
        (*estate).rettype = VOIDOID as Oid;
    }

    PLPGSQL_RC_RETURN as c_int
}

/* ----------
 * exec_stmt_return_next		Evaluate an expression and add it to the
 *								list of tuples returned by the current
 *								SRF.
 * ----------
 */
unsafe fn exec_stmt_return_next(
    estate: *mut PLpgSQL_execstate,
    stmt: *mut PLpgSQL_stmt_return_next,
) -> c_int {
    pg_func!(exec_stmt_return_next);
    let tupdesc: TupleDesc;
    let natts: c_int;
    let mut tuple: HeapTuple;
    let oldcontext: MemoryContext;

    if !(*estate).retisset {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("cannot use RETURN NEXT in a non-SETOF function")
        );
    }

    if (*estate).tuple_store.is_null() {
        exec_init_tuple_store(estate);
    }

    /* tuple_store_desc will be filled by exec_init_tuple_store */
    tupdesc = (*estate).tuple_store_desc;
    natts = (*tupdesc).natts;

    /*
     * Special case path when the RETURN NEXT expression is a simple variable
     * reference; in particular, this path is always taken in functions with
     * one or more OUT parameters.
     *
     * Unlike exec_stmt_return, there's no special win here for R/W expanded
     * values, since they'll have to get flattened to go into the tuplestore.
     * Indeed, we'd better make them R/O to avoid any risk of the casting step
     * changing them in-place.
     */
    if (*stmt).retvarno >= 0 {
        let retvar: *mut PLpgSQL_datum = *(*estate).datums.add((*stmt).retvarno as usize);

        match (*retvar).dtype {
            /* (Port: the C's PROMISE case falls through to VAR: an or-pattern.) */
            PLPGSQL_DTYPE_PROMISE | PLPGSQL_DTYPE_VAR => {
                if (*retvar).dtype == PLPGSQL_DTYPE_PROMISE {
                    /* fulfill promise if needed, then handle like regular var */
                    plpgsql_fulfill_promise(estate, retvar as *mut PLpgSQL_var);

                    /* pg_fallthrough; */
                }

                {
                    let var: *mut PLpgSQL_var = retvar as *mut PLpgSQL_var;
                    let mut retval: Datum = (*var).value;
                    let mut isNull: bool = (*var).isnull;
                    let attr: Form_pg_attribute;

                    if natts != 1 {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_DATATYPE_MISMATCH),
                            errmsg!("wrong result type supplied in RETURN NEXT")
                        );
                    }

                    /* let's be very paranoid about the cast step */
                    retval = MakeExpandedObjectReadOnly(retval, isNull, (*(*var).datatype).typlen);

                    /* coerce type if needed */
                    attr = TupleDescAttr(tupdesc, 0);
                    retval = exec_cast_value(
                        estate,
                        retval,
                        &raw mut isNull,
                        (*(*var).datatype).typoid,
                        (*(*var).datatype).atttypmod,
                        (*attr).atttypid,
                        (*attr).atttypmod,
                    );

                    tuplestore_putvalues(
                        (*estate).tuple_store,
                        tupdesc,
                        &raw mut retval,
                        &raw mut isNull,
                    );
                }
            }

            PLPGSQL_DTYPE_REC => {
                let rec: *mut PLpgSQL_rec = retvar as *mut PLpgSQL_rec;
                let rec_tupdesc: TupleDesc;
                let tupmap: *mut TupleConversionMap;

                /* If rec is null, try to convert it to a row of nulls */
                if (*rec).erh.is_null() {
                    instantiate_empty_record_variable(estate, rec);
                }
                if ExpandedRecordIsEmpty((*rec).erh) {
                    deconstruct_expanded_record((*rec).erh);
                }

                /* Use eval_mcontext for tuple conversion work */
                oldcontext = MemoryContextSwitchTo(get_eval_mcontext(estate));
                rec_tupdesc = expanded_record_get_tupdesc((*rec).erh);
                tupmap = convert_tuples_by_position(
                    rec_tupdesc,
                    tupdesc,
                    c"wrong record type supplied in RETURN NEXT".as_ptr(), /* gettext_noop */
                );
                tuple = expanded_record_get_tuple((*rec).erh);
                if !tupmap.is_null() {
                    tuple = execute_attr_map_tuple(tuple, tupmap);
                } else {
                    /*
                     * Expanded records should always have valid contents,
                     * so we don't need a version check here.
                     */
                }
                tuplestore_puttuple((*estate).tuple_store, tuple);
                MemoryContextSwitchTo(oldcontext);
            }

            PLPGSQL_DTYPE_ROW => {
                let row: *mut PLpgSQL_row = retvar as *mut PLpgSQL_row;

                /* We get here if there are multiple OUT parameters */

                /* Use eval_mcontext for tuple conversion work */
                oldcontext = MemoryContextSwitchTo(get_eval_mcontext(estate));
                tuple = make_tuple_from_row(estate, row, tupdesc);
                if tuple.is_null() {
                    /* should not happen */
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DATATYPE_MISMATCH),
                        errmsg!("wrong record type supplied in RETURN NEXT")
                    );
                }
                tuplestore_puttuple((*estate).tuple_store, tuple);
                MemoryContextSwitchTo(oldcontext);
            }

            _ => {
                elog!(ERROR, "unrecognized dtype: %d", (*retvar).dtype as c_int);
            }
        }
    } else if !(*stmt).expr.is_null() {
        let mut retval: Datum;
        let mut isNull: bool = false; /* uninitialized in the C */
        let mut rettype: Oid = InvalidOid; /* uninitialized in the C */
        let mut rettypmod: int32 = 0; /* uninitialized in the C */

        retval = exec_eval_expr(
            estate,
            (*stmt).expr,
            &raw mut isNull,
            &raw mut rettype,
            &raw mut rettypmod,
        );

        if (*estate).retistuple {
            /* Expression should be of RECORD or composite type */
            if !isNull {
                let mut tmptup: MaybeUninit<HeapTupleData> = MaybeUninit::uninit();
                let retvaldesc: TupleDesc;
                let tupmap: *mut TupleConversionMap;

                if !type_is_rowtype(rettype) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DATATYPE_MISMATCH),
                        errmsg!(
                            "cannot return non-composite value from function returning composite type"
                        )
                    );
                }

                /* Use eval_mcontext for tuple conversion work */
                oldcontext = MemoryContextSwitchTo(get_eval_mcontext(estate));
                retvaldesc = deconstruct_composite_datum(retval, tmptup.as_mut_ptr());
                tuple = tmptup.as_mut_ptr();
                tupmap = convert_tuples_by_position(
                    retvaldesc,
                    tupdesc,
                    c"returned record type does not match expected record type".as_ptr(), /* gettext_noop */
                );
                if !tupmap.is_null() {
                    tuple = execute_attr_map_tuple(tuple, tupmap);
                } else {
                    /*
                     * No need to check the version here, due to
                     * deconstruct_composite_datum() already having checked.
                     */
                }

                tuplestore_puttuple((*estate).tuple_store, tuple);
                ReleaseTupleDesc(retvaldesc);
                MemoryContextSwitchTo(oldcontext);
            } else {
                /* Composite NULL --- store a row of nulls */
                let nulldatums: *mut Datum;
                let nullflags: *mut bool;

                nulldatums =
                    eval_mcontext_alloc0(estate, (natts as Size).wrapping_mul(size_of::<Datum>()))
                        as *mut Datum;
                nullflags =
                    eval_mcontext_alloc(estate, (natts as Size).wrapping_mul(size_of::<bool>()))
                        as *mut bool;
                memset(
                    nullflags.cast(),
                    true as c_int,
                    (natts as Size).wrapping_mul(size_of::<bool>()),
                );
                tuplestore_putvalues((*estate).tuple_store, tupdesc, nulldatums, nullflags);
            }
        } else {
            let attr: Form_pg_attribute;

            /* Simple scalar result */
            if natts != 1 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!("wrong result type supplied in RETURN NEXT")
                );
            }

            /* coerce type if needed */
            attr = TupleDescAttr(tupdesc, 0);
            retval = exec_cast_value(
                estate,
                retval,
                &raw mut isNull,
                rettype,
                rettypmod,
                (*attr).atttypid,
                (*attr).atttypmod,
            );

            tuplestore_putvalues(
                (*estate).tuple_store,
                tupdesc,
                &raw mut retval,
                &raw mut isNull,
            );
        }
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("RETURN NEXT must have a parameter")
        );
    }

    exec_eval_cleanup(estate);

    PLPGSQL_RC_OK as c_int
}

/* ----------
 * exec_stmt_return_query		Evaluate a query and add it to the
 *								list of tuples returned by the current
 *								SRF.
 * ----------
 */
unsafe fn exec_stmt_return_query(
    estate: *mut PLpgSQL_execstate,
    stmt: *mut PLpgSQL_stmt_return_query,
) -> c_int {
    pg_func!(exec_stmt_return_query);
    let tcount: int64;
    let treceiver: *mut DestReceiver;
    let rc: c_int;
    let processed: uint64;
    let stmt_mcontext: MemoryContext = get_stmt_mcontext(estate);
    let oldcontext: MemoryContext;

    if !(*estate).retisset {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("cannot use RETURN QUERY in a non-SETOF function")
        );
    }

    if (*estate).tuple_store.is_null() {
        exec_init_tuple_store(estate);
    }
    /* There might be some tuples in the tuplestore already */
    tcount = tuplestore_tuple_count((*estate).tuple_store);

    /*
     * Set up DestReceiver to transfer results directly to tuplestore,
     * converting rowtype if necessary.  DestReceiver lives in mcontext.
     */
    oldcontext = MemoryContextSwitchTo(stmt_mcontext);
    treceiver = CreateDestReceiver(DestTuplestore);
    SetTuplestoreDestReceiverParams(
        treceiver,
        (*estate).tuple_store,
        (*estate).tuple_store_cxt,
        false,
        (*estate).tuple_store_desc,
        c"structure of query does not match function result type".as_ptr(), /* gettext_noop */
    );
    MemoryContextSwitchTo(oldcontext);

    if !(*stmt).query.is_null() {
        /* static query */
        let expr: *mut PLpgSQL_expr = (*stmt).query;
        let paramLI: ParamListInfo;
        let mut options: SPIExecuteOptions = zeroed(); /* uninitialized in the C; memset below */

        /*
         * On the first call for this expression generate the plan.
         */
        if (*expr).plan.is_null() {
            exec_prepare_plan(estate, expr, CURSOR_OPT_PARALLEL_OK);
        }

        /*
         * Set up ParamListInfo to pass to executor
         */
        paramLI = setup_param_list(estate, expr);

        /*
         * Execute the query
         */
        memset((&raw mut options).cast(), 0, size_of::<SPIExecuteOptions>());
        options.params = paramLI;
        options.read_only = (*estate).readonly_func;
        options.must_return_tuples = true;
        options.dest = treceiver;

        rc = SPI_execute_plan_extended((*expr).plan, &raw const options);
        if rc < 0 {
            elog!(
                ERROR,
                "SPI_execute_plan_extended failed executing query \"%s\": %s",
                (*expr).query,
                SPI_result_code_string(rc)
            );
        }
    } else {
        /* RETURN QUERY EXECUTE */
        let query: Datum;
        let mut isnull: bool = false; /* uninitialized in the C */
        let mut restype: Oid = InvalidOid; /* uninitialized in the C */
        let mut restypmod: int32 = 0; /* uninitialized in the C */
        let mut querystr: *mut c_char;
        let mut options: SPIExecuteOptions = zeroed(); /* uninitialized in the C; memset below */

        /*
         * Evaluate the string expression after the EXECUTE keyword. Its
         * result is the querystring we have to execute.
         */
        Assert!(!(*stmt).dynquery.is_null());
        query = exec_eval_expr(
            estate,
            (*stmt).dynquery,
            &raw mut isnull,
            &raw mut restype,
            &raw mut restypmod,
        );
        if isnull {
            ereport!(
                ERROR,
                errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                errmsg!("query string argument of EXECUTE is null")
            );
        }

        /* Get the C-String representation */
        querystr = convert_value_to_string(estate, query, restype);

        /* copy it into the stmt_mcontext before we clean up */
        querystr = MemoryContextStrdup(stmt_mcontext, querystr);

        exec_eval_cleanup(estate);

        /* Execute query, passing params if necessary */
        memset((&raw mut options).cast(), 0, size_of::<SPIExecuteOptions>());
        options.params = exec_eval_using_params(estate, (*stmt).params);
        options.read_only = (*estate).readonly_func;
        options.must_return_tuples = true;
        options.dest = treceiver;

        rc = SPI_execute_extended(querystr, &raw const options);
        if rc < 0 {
            elog!(
                ERROR,
                "SPI_execute_extended failed executing query \"%s\": %s",
                querystr,
                SPI_result_code_string(rc)
            );
        }
    }

    /* Clean up */
    ((*treceiver).rDestroy.unwrap_unchecked())(treceiver);
    exec_eval_cleanup(estate);
    MemoryContextReset(stmt_mcontext);

    /* Count how many tuples we got */
    processed = tuplestore_tuple_count((*estate).tuple_store).wrapping_sub(tcount) as uint64;

    (*estate).eval_processed = processed;
    exec_set_found(estate, processed != 0);

    PLPGSQL_RC_OK as c_int
}

unsafe fn exec_init_tuple_store(estate: *mut PLpgSQL_execstate) {
    pg_func!(exec_init_tuple_store);
    let rsi: *mut ReturnSetInfo = (*estate).rsi;
    let oldcxt: MemoryContext;
    let oldowner: ResourceOwner;

    /*
     * Check caller can handle a set result in the way we want
     */
    if rsi.is_null() || !IsA(rsi, T_ReturnSetInfo) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("set-valued function called in context that cannot accept a set")
        );
    }

    if ((*rsi).allowedModes & SFRM_Materialize as c_int) == 0 || (*rsi).expectedDesc.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("materialize mode required, but it is not allowed in this context")
        );
    }

    /*
     * Switch to the right memory context and resource owner for storing the
     * tuplestore for return set. If we're within a subtransaction opened for
     * an exception-block, for example, we must still create the tuplestore in
     * the resource owner that was active when this function was entered, and
     * not in the subtransaction resource owner.
     */
    oldcxt = MemoryContextSwitchTo((*estate).tuple_store_cxt);
    oldowner = CurrentResourceOwner;
    CurrentResourceOwner = (*estate).tuple_store_owner;

    (*estate).tuple_store = tuplestore_begin_heap(
        ((*rsi).allowedModes & SFRM_Materialize_Random as c_int) != 0,
        false,
        work_mem,
    );

    CurrentResourceOwner = oldowner;
    MemoryContextSwitchTo(oldcxt);

    (*estate).tuple_store_desc = (*rsi).expectedDesc;
}

/// ```c
/// #define SET_RAISE_OPTION_TEXT(opt, name) \
/// do { \
///     if (opt) \
///         ereport(ERROR, \
///                 (errcode(ERRCODE_SYNTAX_ERROR), \
///                  errmsg("RAISE option already specified: %s", \
///                         name))); \
///     opt = MemoryContextStrdup(stmt_mcontext, extval); \
/// } while (0)
/// ```
///
/// (Port: the C's macro uses exec_stmt_raise's locals stmt_mcontext and
/// extval; a Rust macro cannot name the caller's locals, so they are its
/// first two arguments: SET_RAISE_OPTION_TEXT!(stmt_mcontext, extval,
/// err_message, c"MESSAGE").)
macro_rules! SET_RAISE_OPTION_TEXT {
    ($stmt_mcontext:expr, $extval:expr, $opt:ident, $name:expr) => {{
        if !$opt.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("RAISE option already specified: %s", $name.as_ptr())
            );
        }
        $opt = MemoryContextStrdup($stmt_mcontext, $extval);
    }};
}

/* ----------
 * exec_stmt_raise			Build a message and throw it with elog()
 * ----------
 */
unsafe fn exec_stmt_raise(estate: *mut PLpgSQL_execstate, stmt: *mut PLpgSQL_stmt_raise) -> c_int {
    pg_func!(exec_stmt_raise);
    let mut err_code: c_int = 0;
    let mut condname: *mut c_char = null_mut();
    let mut err_message: *mut c_char = null_mut();
    let mut err_detail: *mut c_char = null_mut();
    let mut err_hint: *mut c_char = null_mut();
    let mut err_column: *mut c_char = null_mut();
    let mut err_constraint: *mut c_char = null_mut();
    let mut err_datatype: *mut c_char = null_mut();
    let mut err_table: *mut c_char = null_mut();
    let mut err_schema: *mut c_char = null_mut();
    let stmt_mcontext: MemoryContext;
    let mut lc: *mut ListCell;

    /* RAISE with no parameters: re-throw current exception */
    if (*stmt).condname.is_null() && (*stmt).message.is_null() && (*stmt).options == NIL {
        if !(*estate).cur_error.is_null() {
            ReThrowError((*estate).cur_error);
        }
        /* oops, we're not inside a handler */
        ereport!(
            ERROR,
            errcode(ERRCODE_STACKED_DIAGNOSTICS_ACCESSED_WITHOUT_ACTIVE_HANDLER),
            errmsg!("RAISE without parameters cannot be used outside an exception handler")
        );
    }

    /* We'll need to accumulate the various strings in stmt_mcontext */
    stmt_mcontext = get_stmt_mcontext(estate);

    if !(*stmt).condname.is_null() {
        err_code = plpgsql_recognize_err_condition((*stmt).condname, true);
        condname = MemoryContextStrdup(stmt_mcontext, (*stmt).condname);
    }

    if !(*stmt).message.is_null() {
        let mut ds: StringInfoData = zeroed(); /* uninitialized in the C */
        let mut current_param: *mut ListCell;
        let mut cp: *mut c_char;
        let oldcontext: MemoryContext;

        /* build string in stmt_mcontext */
        oldcontext = MemoryContextSwitchTo(stmt_mcontext);
        initStringInfo(&raw mut ds);
        MemoryContextSwitchTo(oldcontext);

        current_param = list_head((*stmt).params);

        cp = (*stmt).message;
        while *cp != 0 {
            /*
             * Occurrences of a single % are replaced by the next parameter's
             * external representation. Double %'s are converted to one %.
             */
            if *cp.add(0) == b'%' as c_char {
                let mut paramtypeid: Oid = InvalidOid; /* uninitialized in the C */
                let mut paramtypmod: int32 = 0; /* uninitialized in the C */
                let paramvalue: Datum;
                let mut paramisnull: bool = false; /* uninitialized in the C */
                let extval: *mut c_char;

                if *cp.add(1) == b'%' as c_char {
                    appendStringInfoChar(&raw mut ds, b'%' as c_char);
                    cp = cp.add(1);
                    /* the for loop's cp++ before the continue */
                    cp = cp.add(1);
                    continue;
                }

                /* should have been checked at compile time */
                if current_param.is_null() {
                    elog!(ERROR, "unexpected RAISE parameter list length");
                }

                paramvalue = exec_eval_expr(
                    estate,
                    *lfirst(current_param) as *mut PLpgSQL_expr,
                    &raw mut paramisnull,
                    &raw mut paramtypeid,
                    &raw mut paramtypmod,
                );

                if paramisnull {
                    extval = c"<NULL>".as_ptr() as *mut c_char;
                } else {
                    extval = convert_value_to_string(estate, paramvalue, paramtypeid);
                }
                appendStringInfoString(&raw mut ds, extval);
                current_param = lnext((*stmt).params, current_param);
                exec_eval_cleanup(estate);
            } else {
                appendStringInfoChar(&raw mut ds, *cp.add(0));
            }
            cp = cp.add(1);
        }

        /* should have been checked at compile time */
        if !current_param.is_null() {
            elog!(ERROR, "unexpected RAISE parameter list length");
        }

        err_message = ds.data;
    }

    foreach!(lc, (*stmt).options, {
        let opt: *mut PLpgSQL_raise_option = *lfirst(lc) as *mut PLpgSQL_raise_option;
        let optionvalue: Datum;
        let mut optionisnull: bool = false; /* uninitialized in the C */
        let mut optiontypeid: Oid = InvalidOid; /* uninitialized in the C */
        let mut optiontypmod: int32 = 0; /* uninitialized in the C */
        let extval: *mut c_char;

        optionvalue = exec_eval_expr(
            estate,
            (*opt).expr,
            &raw mut optionisnull,
            &raw mut optiontypeid,
            &raw mut optiontypmod,
        );
        if optionisnull {
            ereport!(
                ERROR,
                errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                errmsg!("RAISE statement option cannot be null")
            );
        }

        extval = convert_value_to_string(estate, optionvalue, optiontypeid);

        match (*opt).opt_type {
            PLPGSQL_RAISEOPTION_ERRCODE => {
                if err_code != 0 {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!("RAISE option already specified: %s", c"ERRCODE".as_ptr())
                    );
                }
                err_code = plpgsql_recognize_err_condition(extval, true);
                condname = MemoryContextStrdup(stmt_mcontext, extval);
            }
            PLPGSQL_RAISEOPTION_MESSAGE => {
                SET_RAISE_OPTION_TEXT!(stmt_mcontext, extval, err_message, c"MESSAGE");
            }
            PLPGSQL_RAISEOPTION_DETAIL => {
                SET_RAISE_OPTION_TEXT!(stmt_mcontext, extval, err_detail, c"DETAIL");
            }
            PLPGSQL_RAISEOPTION_HINT => {
                SET_RAISE_OPTION_TEXT!(stmt_mcontext, extval, err_hint, c"HINT");
            }
            PLPGSQL_RAISEOPTION_COLUMN => {
                SET_RAISE_OPTION_TEXT!(stmt_mcontext, extval, err_column, c"COLUMN");
            }
            PLPGSQL_RAISEOPTION_CONSTRAINT => {
                SET_RAISE_OPTION_TEXT!(stmt_mcontext, extval, err_constraint, c"CONSTRAINT");
            }
            PLPGSQL_RAISEOPTION_DATATYPE => {
                SET_RAISE_OPTION_TEXT!(stmt_mcontext, extval, err_datatype, c"DATATYPE");
            }
            PLPGSQL_RAISEOPTION_TABLE => {
                SET_RAISE_OPTION_TEXT!(stmt_mcontext, extval, err_table, c"TABLE");
            }
            PLPGSQL_RAISEOPTION_SCHEMA => {
                SET_RAISE_OPTION_TEXT!(stmt_mcontext, extval, err_schema, c"SCHEMA");
            }
            _ => {
                elog!(
                    ERROR,
                    "unrecognized raise option: %d",
                    (*opt).opt_type as c_int
                );
            }
        }

        exec_eval_cleanup(estate);
    });

    /* Default code if nothing specified */
    if err_code == 0 && (*stmt).elog_level >= ERROR {
        err_code = ERRCODE_RAISE_EXCEPTION;
    }

    /* Default error message if nothing specified */
    if err_message.is_null() {
        if !condname.is_null() {
            err_message = condname;
            #[allow(unused_assignments)] /* the C's dead store, kept */
            {
                condname = null_mut();
            }
        } else {
            err_message = MemoryContextStrdup(stmt_mcontext, unpack_sql_state(err_code));
        }
    }

    /*
     * Throw the error (may or may not come back)
     */
    ereport!(
        (*stmt).elog_level,
        if err_code != 0 { errcode(err_code) } else { 0 },
        errmsg_internal!("%s", err_message),
        if !err_detail.is_null() {
            errdetail_internal!("%s", err_detail)
        } else {
            0
        },
        if !err_hint.is_null() {
            errhint!("%s", err_hint)
        } else {
            0
        },
        if !err_column.is_null() {
            err_generic_string(PG_DIAG_COLUMN_NAME as c_int, err_column)
        } else {
            0
        },
        if !err_constraint.is_null() {
            err_generic_string(PG_DIAG_CONSTRAINT_NAME as c_int, err_constraint)
        } else {
            0
        },
        if !err_datatype.is_null() {
            err_generic_string(PG_DIAG_DATATYPE_NAME as c_int, err_datatype)
        } else {
            0
        },
        if !err_table.is_null() {
            err_generic_string(PG_DIAG_TABLE_NAME as c_int, err_table)
        } else {
            0
        },
        if !err_schema.is_null() {
            err_generic_string(PG_DIAG_SCHEMA_NAME as c_int, err_schema)
        } else {
            0
        }
    );

    /* Clean up transient strings */
    MemoryContextReset(stmt_mcontext);

    PLPGSQL_RC_OK as c_int
}

/* ----------
 * exec_stmt_assert			Assert statement
 * ----------
 */
unsafe fn exec_stmt_assert(
    estate: *mut PLpgSQL_execstate,
    stmt: *mut PLpgSQL_stmt_assert,
) -> c_int {
    pg_func!(exec_stmt_assert);
    let value: bool;
    let mut isnull: bool = false; /* uninitialized in the C */

    /* do nothing when asserts are not enabled */
    if !plpgsql_check_asserts {
        return PLPGSQL_RC_OK as c_int;
    }

    value = exec_eval_boolean(estate, (*stmt).cond, &raw mut isnull);
    exec_eval_cleanup(estate);

    if isnull || !value {
        let mut message: *mut c_char = null_mut();

        if !(*stmt).message.is_null() {
            let val: Datum;
            let mut typeid: Oid = InvalidOid; /* uninitialized in the C */
            let mut typmod: int32 = 0; /* uninitialized in the C */

            val = exec_eval_expr(
                estate,
                (*stmt).message,
                &raw mut isnull,
                &raw mut typeid,
                &raw mut typmod,
            );
            if !isnull {
                message = convert_value_to_string(estate, val, typeid);
            }
            /* we mustn't do exec_eval_cleanup here */
        }

        ereport!(
            ERROR,
            errcode(ERRCODE_ASSERT_FAILURE),
            if !message.is_null() {
                errmsg_internal!("%s", message)
            } else {
                errmsg!("assertion failed")
            }
        );
    }

    PLPGSQL_RC_OK as c_int
}

/* ----------
 * Initialize a mostly empty execution state
 * ----------
 */
unsafe fn plpgsql_estate_setup(
    estate: *mut PLpgSQL_execstate,
    func: *mut PLpgSQL_function,
    rsi: *mut ReturnSetInfo,
    simple_eval_estate: *mut EState,
    simple_eval_resowner: ResourceOwner,
) {
    let mut ctl: HASHCTL = zeroed(); /* uninitialized in the C */

    /* this link will be restored at exit from plpgsql_call_handler */
    (*func).cur_estate = estate;

    (*estate).func = func;
    (*estate).trigdata = null_mut();
    (*estate).evtrigdata = null_mut();

    (*estate).retval = 0 as Datum;
    (*estate).retisnull = true;
    (*estate).rettype = InvalidOid;

    (*estate).fn_rettype = (*func).fn_rettype;
    (*estate).retistuple = (*func).fn_retistuple;
    (*estate).retisset = (*func).fn_retset;

    (*estate).readonly_func = (*func).fn_readonly;
    (*estate).atomic = true;

    (*estate).exitlabel = null_mut();
    (*estate).cur_error = null_mut();

    (*estate).tuple_store = null_mut();
    (*estate).tuple_store_desc = null_mut();
    if !rsi.is_null() {
        (*estate).tuple_store_cxt = (*(*rsi).econtext).ecxt_per_query_memory;
        (*estate).tuple_store_owner = CurrentResourceOwner;
    } else {
        (*estate).tuple_store_cxt = null_mut();
        (*estate).tuple_store_owner = null_mut();
    }
    (*estate).rsi = rsi;

    (*estate).found_varno = (*func).found_varno;
    (*estate).ndatums = (*func).ndatums;
    (*estate).datums = null_mut();
    /* the datums array will be filled by copy_plpgsql_datums() */
    (*estate).datum_context = CurrentMemoryContext;

    /* initialize our ParamListInfo with appropriate hook functions */
    (*estate).paramLI = makeParamList(0);
    (*(*estate).paramLI).paramFetch = Some(plpgsql_param_fetch);
    (*(*estate).paramLI).paramFetchArg = estate as *mut c_void;
    (*(*estate).paramLI).paramCompile = Some(plpgsql_param_compile);
    (*(*estate).paramLI).paramCompileArg = null_mut(); /* not needed */
    /*
     * (ParserSetupHook) plpgsql_parser_setup: the C casts the function, whose
     * second parameter is a PLpgSQL_expr *, to the hook's type, whose second
     * parameter is a void *.
     */
    (*(*estate).paramLI).parserSetup = Some(core::mem::transmute::<
        unsafe extern "C" fn(*mut ParseState, *mut PLpgSQL_expr),
        unsafe extern "C" fn(*mut ParseState, *mut c_void),
    >(plpgsql_parser_setup));
    (*(*estate).paramLI).parserSetupArg = null_mut(); /* filled during use */
    (*(*estate).paramLI).numParams = (*estate).ndatums;

    /* Create the session-wide cast-expression hash if we didn't already */
    if cast_expr_hash.is_null() {
        ctl.keysize = size_of::<plpgsql_CastHashKey>();
        ctl.entrysize = size_of::<plpgsql_CastExprHashEntry>();
        cast_expr_hash = hash_create(
            c"PLpgSQL cast expressions".as_ptr(),
            16, /* start small and extend */
            &raw const ctl,
            HASH_ELEM | HASH_BLOBS,
        );
    }

    /* set up for use of appropriate simple-expression EState and cast hash */
    if !simple_eval_estate.is_null() {
        (*estate).simple_eval_estate = simple_eval_estate;
        /* Private cast hash just lives in function's main context */
        ctl.keysize = size_of::<plpgsql_CastHashKey>();
        ctl.entrysize = size_of::<plpgsql_CastHashEntry>();
        ctl.hcxt = CurrentMemoryContext;
        (*estate).cast_hash = hash_create(
            c"PLpgSQL private cast cache".as_ptr(),
            16, /* start small and extend */
            &raw const ctl,
            HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
        );
    } else {
        (*estate).simple_eval_estate = shared_simple_eval_estate;
        /* Create the session-wide cast-info hash table if we didn't already */
        if shared_cast_hash.is_null() {
            ctl.keysize = size_of::<plpgsql_CastHashKey>();
            ctl.entrysize = size_of::<plpgsql_CastHashEntry>();
            shared_cast_hash = hash_create(
                c"PLpgSQL cast cache".as_ptr(),
                16, /* start small and extend */
                &raw const ctl,
                HASH_ELEM | HASH_BLOBS,
            );
        }
        (*estate).cast_hash = shared_cast_hash;
    }
    /* likewise for the simple-expression resource owner */
    if !simple_eval_resowner.is_null() {
        (*estate).simple_eval_resowner = simple_eval_resowner;
    } else {
        (*estate).simple_eval_resowner = shared_simple_eval_resowner;
    }

    /* if there's a procedure resowner, it'll be filled in later */
    (*estate).procedure_resowner = null_mut();

    /*
     * We start with no stmt_mcontext; one will be created only if needed.
     * That context will be a direct child of the function's main execution
     * context.  Additional stmt_mcontexts might be created as children of it.
     */
    (*estate).stmt_mcontext = null_mut();
    (*estate).stmt_mcontext_parent = CurrentMemoryContext;

    (*estate).eval_tuptable = null_mut();
    (*estate).eval_processed = 0;
    (*estate).eval_econtext = null_mut();

    (*estate).err_stmt = null_mut();
    (*estate).err_var = null_mut();
    (*estate).err_text = null();

    (*estate).plugin_info = null_mut();

    /*
     * Create an EState and ExprContext for evaluation of simple expressions.
     */
    plpgsql_create_econtext(estate);

    /*
     * Let the plugin, if any, see this function before we initialize local
     * PL/pgSQL variables.  Note that we also give the plugin a few function
     * pointers, so it can call back into PL/pgSQL for doing things like
     * variable assignments and stack traces.
     */
    if !(*plpgsql_plugin_ptr).is_null() {
        (**plpgsql_plugin_ptr).error_callback = Some(plpgsql_exec_error_callback);
        (**plpgsql_plugin_ptr).assign_expr = Some(exec_assign_expr);
        (**plpgsql_plugin_ptr).assign_value = Some(exec_assign_value);
        (**plpgsql_plugin_ptr).eval_datum = Some(exec_eval_datum);
        (**plpgsql_plugin_ptr).cast_value = Some(exec_cast_value);

        if (**plpgsql_plugin_ptr).func_setup.is_some() {
            ((**plpgsql_plugin_ptr).func_setup.unwrap_unchecked())(estate, func);
        }
    }
}

/* ----------
 * Release temporary memory used by expression/subselect evaluation
 *
 * NB: the result of the evaluation is no longer valid after this is done,
 * unless it is a pass-by-value datatype.
 * ----------
 */
unsafe fn exec_eval_cleanup(estate: *mut PLpgSQL_execstate) {
    /* Clear result of a full SPI_execute */
    if !(*estate).eval_tuptable.is_null() {
        SPI_freetuptable((*estate).eval_tuptable);
    }
    (*estate).eval_tuptable = null_mut();

    /*
     * Clear result of exec_eval_simple_expr (but keep the econtext).  This
     * also clears any short-lived allocations done via get_eval_mcontext.
     */
    if !(*estate).eval_econtext.is_null() {
        ResetExprContext((*estate).eval_econtext);
    }
}

/* ----------
 * Generate a prepared plan
 *
 * CAUTION: it is possible for this function to throw an error after it has
 * built a SPIPlan and saved it in expr->plan.  Therefore, be wary of doing
 * additional things contingent on expr->plan being NULL.  That is, given
 * code like
 *
 *	if (query->plan == NULL)
 *	{
 *		// okay to put setup code here
 *		exec_prepare_plan(estate, query, ...);
 *		// NOT okay to put more logic here
 *	}
 *
 * extra steps at the end are unsafe because they will not be executed when
 * re-executing the calling statement, if exec_prepare_plan failed the first
 * time.  This is annoyingly error-prone, but the alternatives are worse.
 * ----------
 */
unsafe fn exec_prepare_plan(
    estate: *mut PLpgSQL_execstate,
    expr: *mut PLpgSQL_expr,
    cursorOptions: c_int,
) {
    pg_func!(exec_prepare_plan);
    let plan: SPIPlanPtr;
    let mut options: SPIPrepareOptions = zeroed(); /* uninitialized in the C; memset below */

    /*
     * Generate and save the plan
     */
    memset((&raw mut options).cast(), 0, size_of::<SPIPrepareOptions>());
    /*
     * (ParserSetupHook) plpgsql_parser_setup: the C casts the function, whose
     * second parameter is a PLpgSQL_expr *, to the hook's type, whose second
     * parameter is a void *.
     */
    options.parserSetup = Some(core::mem::transmute::<
        unsafe extern "C" fn(*mut ParseState, *mut PLpgSQL_expr),
        unsafe extern "C" fn(*mut ParseState, *mut c_void),
    >(plpgsql_parser_setup));
    options.parserSetupArg = expr as *mut c_void;
    options.parseMode = (*expr).parseMode;
    options.cursorOptions = cursorOptions;
    plan = SPI_prepare_extended((*expr).query, &raw const options);
    if plan.is_null() {
        elog!(
            ERROR,
            "SPI_prepare_extended failed for \"%s\": %s",
            (*expr).query,
            SPI_result_code_string(SPI_result)
        );
    }

    SPI_keepplan(plan);
    (*expr).plan = plan;

    /* Check to see if it's a simple expression */
    exec_simple_check_plan(estate, expr);
}

/* ----------
 * exec_stmt_execsql			Execute an SQL statement (possibly with INTO).
 *
 * Note: some callers rely on this not touching stmt_mcontext.  If it ever
 * needs to use that, fix those callers to push/pop stmt_mcontext.
 * ----------
 */
unsafe fn exec_stmt_execsql(
    estate: *mut PLpgSQL_execstate,
    stmt: *mut PLpgSQL_stmt_execsql,
) -> c_int {
    pg_func!(exec_stmt_execsql);
    let paramLI: ParamListInfo;
    let tcount: c_long;
    let rc: c_int;
    let expr: *mut PLpgSQL_expr = (*stmt).sqlstmt;
    let mut too_many_rows_level: c_int = 0;

    if (plpgsql_extra_errors & PLPGSQL_XCHECK_TOOMANYROWS) != 0 {
        too_many_rows_level = ERROR;
    } else if (plpgsql_extra_warnings & PLPGSQL_XCHECK_TOOMANYROWS) != 0 {
        too_many_rows_level = WARNING;
    }

    /*
     * On the first call for this statement generate the plan, and detect
     * whether the statement is INSERT/UPDATE/DELETE/MERGE
     */
    if (*expr).plan.is_null() {
        exec_prepare_plan(estate, expr, CURSOR_OPT_PARALLEL_OK);
    }

    if !(*stmt).mod_stmt_set {
        let mut l: *mut ListCell;

        (*stmt).mod_stmt = false;
        foreach!(l, SPI_plan_get_plan_sources((*expr).plan), {
            let plansource: *mut CachedPlanSource = *lfirst(l) as *mut CachedPlanSource;

            /*
             * We could look at the raw_parse_tree, but it seems simpler to
             * check the command tag.  Note we should *not* look at the Query
             * tree(s), since those are the result of rewriting and could be
             * stale, or could have been transmogrified into something else
             * entirely.
             */
            if (*plansource).commandTag == CMDTAG_INSERT
                || (*plansource).commandTag == CMDTAG_UPDATE
                || (*plansource).commandTag == CMDTAG_DELETE
                || (*plansource).commandTag == CMDTAG_MERGE
            {
                (*stmt).mod_stmt = true;
                break;
            }
        });
        (*stmt).mod_stmt_set = true;
    }

    /*
     * Some users write "SELECT expr INTO var" instead of "var := expr".  If
     * the expression is simple and the INTO target is a single variable, we
     * can bypass SPI and call ExecEvalExpr() directly.  (exec_eval_expr would
     * actually work for non-simple expressions too, but such an expression
     * might return more or less than one row, complicating matters greatly.
     * The potential performance win is small if it's non-simple, and any
     * errors we might issue would likely look different, so avoid using this
     * code path for non-simple cases.)
     */
    if !(*expr).expr_simple_expr.is_null() && (*stmt).into {
        let target: *mut PLpgSQL_datum = *(*estate).datums.add((*(*stmt).target).dno as usize);

        if (*target).dtype == PLPGSQL_DTYPE_ROW {
            let row: *mut PLpgSQL_row = target as *mut PLpgSQL_row;

            if (*row).nfields == 1 {
                /* OK, there is a single target variable */
                let mut plerrcontext: ErrorContextCallback = zeroed(); /* uninitialized in the C */
                let mut value: Datum = 0 as Datum; /* uninitialized in the C */
                let mut isnull: bool = false; /* uninitialized in the C */
                let mut valtype: Oid = InvalidOid; /* uninitialized in the C */
                let mut valtypmod: int32 = 0; /* uninitialized in the C */
                let simple: bool;

                /*
                 * Setup error traceback support for ereport().  This is so
                 * that error reports for the expression will look similar
                 * whether or not we take this code path.
                 */
                plerrcontext.callback = Some(plpgsql_execsql_error_callback);
                plerrcontext.arg = expr as *mut c_void;
                plerrcontext.previous = error_context_stack;
                error_context_stack = &raw mut plerrcontext;

                /*
                 * Evaluate the already-planned expression.  This fails if the
                 * expression is busy, or if replanning occurs and we find it
                 * is no longer simple.  In such cases, fall through to the
                 * SPI code below.
                 */
                simple = exec_eval_simple_expr(
                    estate,
                    expr,
                    &raw mut value,
                    &raw mut isnull,
                    &raw mut valtype,
                    &raw mut valtypmod,
                );

                /*
                 * Pop the error context stack: the code below would not use
                 * SPI's error handling during the assignment step.
                 */
                error_context_stack = plerrcontext.previous;

                if simple {
                    /* Success; assign the result to the INTO target */
                    exec_assign_value(
                        estate,
                        *(*estate).datums.add(*(*row).varnos.add(0) as usize),
                        value,
                        isnull,
                        valtype,
                        valtypmod,
                    );
                    exec_eval_cleanup(estate);

                    /*
                     * We must duplicate the other effects of the code below,
                     * as well.  We know that exactly one row was returned, so
                     * it doesn't matter whether the INTO was STRICT or not.
                     */
                    exec_set_found(estate, true);
                    (*estate).eval_processed = 1;

                    return PLPGSQL_RC_OK as c_int;
                }
            }
        }
    }

    /*
     * Set up ParamListInfo to pass to executor
     */
    paramLI = setup_param_list(estate, expr);

    /*
     * If we have INTO, then we only need one row back ... but if we have INTO
     * STRICT or extra check too_many_rows, ask for two rows, so that we can
     * verify the statement returns only one.  INSERT/UPDATE/DELETE/MERGE are
     * always treated strictly. Without INTO, just run the statement to
     * completion (tcount = 0).
     *
     * We could just ask for two rows always when using INTO, but there are
     * some cases where demanding the extra row costs significant time, eg by
     * forcing completion of a sequential scan.  So don't do it unless we need
     * to enforce strictness.
     */
    if (*stmt).into {
        if (*stmt).strict || (*stmt).mod_stmt || too_many_rows_level != 0 {
            tcount = 2;
        } else {
            tcount = 1;
        }
    } else {
        tcount = 0;
    }

    /*
     * Execute the plan
     */
    rc = SPI_execute_plan_with_paramlist((*expr).plan, paramLI, (*estate).readonly_func, tcount);

    /*
     * Check for error, and set FOUND if appropriate (for historical reasons
     * we set FOUND only for certain query types).  Also Assert that we
     * identified the statement type the same as SPI did.
     */
    match rc {
        SPI_OK_SELECT => {
            Assert!(!(*stmt).mod_stmt);
            exec_set_found(estate, SPI_processed != 0);
        }

        SPI_OK_INSERT
        | SPI_OK_UPDATE
        | SPI_OK_DELETE
        | SPI_OK_MERGE
        | SPI_OK_INSERT_RETURNING
        | SPI_OK_UPDATE_RETURNING
        | SPI_OK_DELETE_RETURNING
        | SPI_OK_MERGE_RETURNING => {
            Assert!((*stmt).mod_stmt);
            exec_set_found(estate, SPI_processed != 0);
        }

        SPI_OK_SELINTO | SPI_OK_UTILITY => {
            Assert!(!(*stmt).mod_stmt);
        }

        SPI_OK_REWRITTEN => {
            /*
             * The command was rewritten into another kind of command. It's
             * not clear what FOUND would mean in that case (and SPI doesn't
             * return the row count either), so just set it to false.  Note
             * that we can't assert anything about mod_stmt here.
             */
            exec_set_found(estate, false);
        }

        /* Some SPI errors deserve specific error messages */
        SPI_ERROR_COPY => {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot COPY to/from client in PL/pgSQL")
            );
        }

        SPI_ERROR_TRANSACTION => {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("unsupported transaction command in PL/pgSQL")
            );
        }

        _ => {
            elog!(
                ERROR,
                "SPI_execute_plan_with_paramlist failed executing query \"%s\": %s",
                (*expr).query,
                SPI_result_code_string(rc)
            );
        }
    }

    /* All variants should save result info for GET DIAGNOSTICS */
    (*estate).eval_processed = SPI_processed;

    /* Process INTO if present */
    if (*stmt).into {
        let tuptab: *mut SPITupleTable = SPI_tuptable;
        let n: uint64 = SPI_processed;
        let target: *mut PLpgSQL_variable;

        /* If the statement did not return a tuple table, complain */
        if tuptab.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("INTO used with a command that cannot return data")
            );
        }

        /* Fetch target's datum entry */
        target = *(*estate).datums.add((*(*stmt).target).dno as usize) as *mut PLpgSQL_variable;

        /*
         * If SELECT ... INTO specified STRICT, and the query didn't find
         * exactly one row, throw an error.  If STRICT was not specified, then
         * allow the query to find any number of rows.
         */
        if n == 0 {
            if (*stmt).strict {
                let errdetail: *mut c_char;

                if (*(*estate).func).print_strict_params {
                    errdetail = format_expr_params(estate, expr);
                } else {
                    errdetail = null_mut();
                }

                ereport!(
                    ERROR,
                    errcode(ERRCODE_NO_DATA_FOUND),
                    errmsg!("query returned no rows"),
                    if !errdetail.is_null() {
                        errdetail_internal!("parameters: %s", errdetail)
                    } else {
                        0
                    }
                );
            }
            /* set the target to NULL(s) */
            exec_move_row(estate, target, null_mut(), (*tuptab).tupdesc);
        } else {
            if n > 1 && ((*stmt).strict || (*stmt).mod_stmt || too_many_rows_level != 0) {
                let errdetail: *mut c_char;
                let errlevel: c_int;

                if (*(*estate).func).print_strict_params {
                    errdetail = format_expr_params(estate, expr);
                } else {
                    errdetail = null_mut();
                }

                errlevel = if (*stmt).strict || (*stmt).mod_stmt {
                    ERROR
                } else {
                    too_many_rows_level
                };

                ereport!(
                    errlevel,
                    errcode(ERRCODE_TOO_MANY_ROWS),
                    errmsg!("query returned more than one row"),
                    if !errdetail.is_null() {
                        errdetail_internal!("parameters: %s", errdetail)
                    } else {
                        0
                    },
                    errhint!("Make sure the query returns a single row, or use LIMIT 1.")
                );
            }
            /* Put the first result row into the target */
            exec_move_row(estate, target, *(*tuptab).vals.add(0), (*tuptab).tupdesc);
        }

        /* Clean up */
        exec_eval_cleanup(estate);
        SPI_freetuptable(SPI_tuptable);
    } else {
        /* If the statement returned a tuple table, complain */
        if !SPI_tuptable.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("query has no destination for result data"),
                if rc == SPI_OK_SELECT {
                    errhint!("If you want to discard the results of a SELECT, use PERFORM instead.")
                } else {
                    0
                }
            );
        }
    }

    PLPGSQL_RC_OK as c_int
}

/* ----------
 * exec_stmt_dynexecute			Execute a dynamic SQL query
 *					(possibly with INTO).
 * ----------
 */
unsafe fn exec_stmt_dynexecute(
    estate: *mut PLpgSQL_execstate,
    stmt: *mut PLpgSQL_stmt_dynexecute,
) -> c_int {
    pg_func!(exec_stmt_dynexecute);
    let query: Datum;
    let mut isnull: bool = false; /* uninitialized in the C */
    let mut restype: Oid = InvalidOid; /* uninitialized in the C */
    let mut restypmod: int32 = 0; /* uninitialized in the C */
    let mut querystr: *mut c_char;
    let exec_res: c_int;
    let paramLI: ParamListInfo;
    let mut options: SPIExecuteOptions = zeroed(); /* uninitialized in the C; memset below */
    let stmt_mcontext: MemoryContext = get_stmt_mcontext(estate);

    /*
     * First we evaluate the string expression after the EXECUTE keyword. Its
     * result is the querystring we have to execute.
     */
    query = exec_eval_expr(
        estate,
        (*stmt).query,
        &raw mut isnull,
        &raw mut restype,
        &raw mut restypmod,
    );
    if isnull {
        ereport!(
            ERROR,
            errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
            errmsg!("query string argument of EXECUTE is null")
        );
    }

    /* Get the C-String representation */
    querystr = convert_value_to_string(estate, query, restype);

    /* copy it into the stmt_mcontext before we clean up */
    querystr = MemoryContextStrdup(stmt_mcontext, querystr);

    exec_eval_cleanup(estate);

    /*
     * Execute the query without preparing a saved plan.
     */
    paramLI = exec_eval_using_params(estate, (*stmt).params);

    memset((&raw mut options).cast(), 0, size_of::<SPIExecuteOptions>());
    options.params = paramLI;
    options.read_only = (*estate).readonly_func;

    exec_res = SPI_execute_extended(querystr, &raw const options);

    match exec_res {
        SPI_OK_SELECT
        | SPI_OK_INSERT
        | SPI_OK_UPDATE
        | SPI_OK_DELETE
        | SPI_OK_MERGE
        | SPI_OK_INSERT_RETURNING
        | SPI_OK_UPDATE_RETURNING
        | SPI_OK_DELETE_RETURNING
        | SPI_OK_MERGE_RETURNING
        | SPI_OK_UTILITY
        | SPI_OK_REWRITTEN => {}

        0 => {
            /*
             * Also allow a zero return, which implies the querystring
             * contained no commands.
             */
        }

        SPI_OK_SELINTO => {
            /*
             * We want to disallow SELECT INTO for now, because its behavior
             * is not consistent with SELECT INTO in a normal plpgsql context.
             * (We need to reimplement EXECUTE to parse the string as a
             * plpgsql command, not just feed it to SPI_execute.)  This is not
             * a functional limitation because CREATE TABLE AS is allowed.
             */
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("EXECUTE of SELECT ... INTO is not implemented"),
                errhint!(
                    "You might want to use EXECUTE ... INTO or EXECUTE CREATE TABLE ... AS instead."
                )
            );
        }

        /* Some SPI errors deserve specific error messages */
        SPI_ERROR_COPY => {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot COPY to/from client in PL/pgSQL")
            );
        }

        SPI_ERROR_TRANSACTION => {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("EXECUTE of transaction commands is not implemented")
            );
        }

        _ => {
            elog!(
                ERROR,
                "SPI_execute_extended failed executing query \"%s\": %s",
                querystr,
                SPI_result_code_string(exec_res)
            );
        }
    }

    /* Save result info for GET DIAGNOSTICS */
    (*estate).eval_processed = SPI_processed;

    /* Process INTO if present */
    if (*stmt).into {
        let tuptab: *mut SPITupleTable = SPI_tuptable;
        let n: uint64 = SPI_processed;
        let target: *mut PLpgSQL_variable;

        /* If the statement did not return a tuple table, complain */
        if tuptab.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("INTO used with a command that cannot return data")
            );
        }

        /* Fetch target's datum entry */
        target = *(*estate).datums.add((*(*stmt).target).dno as usize) as *mut PLpgSQL_variable;

        /*
         * If SELECT ... INTO specified STRICT, and the query didn't find
         * exactly one row, throw an error.  If STRICT was not specified, then
         * allow the query to find any number of rows.
         */
        if n == 0 {
            if (*stmt).strict {
                let errdetail: *mut c_char;

                if (*(*estate).func).print_strict_params {
                    errdetail = format_preparedparamsdata(estate, paramLI);
                } else {
                    errdetail = null_mut();
                }

                ereport!(
                    ERROR,
                    errcode(ERRCODE_NO_DATA_FOUND),
                    errmsg!("query returned no rows"),
                    if !errdetail.is_null() {
                        errdetail_internal!("parameters: %s", errdetail)
                    } else {
                        0
                    }
                );
            }
            /* set the target to NULL(s) */
            exec_move_row(estate, target, null_mut(), (*tuptab).tupdesc);
        } else {
            if n > 1 && (*stmt).strict {
                let errdetail: *mut c_char;

                if (*(*estate).func).print_strict_params {
                    errdetail = format_preparedparamsdata(estate, paramLI);
                } else {
                    errdetail = null_mut();
                }

                ereport!(
                    ERROR,
                    errcode(ERRCODE_TOO_MANY_ROWS),
                    errmsg!("query returned more than one row"),
                    if !errdetail.is_null() {
                        errdetail_internal!("parameters: %s", errdetail)
                    } else {
                        0
                    }
                );
            }

            /* Put the first result row into the target */
            exec_move_row(estate, target, *(*tuptab).vals.add(0), (*tuptab).tupdesc);
        }
        /* clean up after exec_move_row() */
        exec_eval_cleanup(estate);
    } else {
        /*
         * It might be a good idea to raise an error if the query returned
         * tuples that are being ignored, but historically we have not done
         * that.
         */
    }

    /* Release any result from SPI_execute, as well as transient data */
    SPI_freetuptable(SPI_tuptable);
    MemoryContextReset(stmt_mcontext);

    PLPGSQL_RC_OK as c_int
}

/* ----------
 * exec_stmt_dynfors			Execute a dynamic query, assign each
 *					tuple to a record or row and
 *					execute a group of statements
 *					for it.
 * ----------
 */
unsafe fn exec_stmt_dynfors(
    estate: *mut PLpgSQL_execstate,
    stmt: *mut PLpgSQL_stmt_dynfors,
) -> c_int {
    let portal: Portal;
    let rc: c_int;

    portal = exec_dynquery_with_params(
        estate,
        (*stmt).query,
        (*stmt).params,
        null(),
        CURSOR_OPT_NO_SCROLL,
    );

    /*
     * Execute the loop
     */
    rc = exec_for_query(estate, stmt as *mut PLpgSQL_stmt_forq, portal, true);

    /*
     * Close the implicit cursor
     */
    SPI_cursor_close(portal);

    rc
}

/* ----------
 * exec_stmt_open			Execute an OPEN cursor statement
 * ----------
 */
unsafe fn exec_stmt_open(estate: *mut PLpgSQL_execstate, stmt: *mut PLpgSQL_stmt_open) -> c_int {
    pg_func!(exec_stmt_open);
    let curvar: *mut PLpgSQL_var;
    let mut stmt_mcontext: MemoryContext = null_mut();
    let mut curname: *mut c_char = null_mut();
    let query: *mut PLpgSQL_expr;
    let portal: Portal;
    let paramLI: ParamListInfo;

    /* ----------
     * Get the cursor variable and if it has an assigned name, check
     * that it's not in use currently.
     * ----------
     */
    curvar = *(*estate).datums.add((*stmt).curvar as usize) as *mut PLpgSQL_var;
    if !(*curvar).isnull {
        let oldcontext: MemoryContext;

        /* We only need stmt_mcontext to hold the cursor name string */
        stmt_mcontext = get_stmt_mcontext(estate);
        oldcontext = MemoryContextSwitchTo(stmt_mcontext);
        curname = TextDatumGetCString((*curvar).value);
        MemoryContextSwitchTo(oldcontext);

        if !SPI_cursor_find(curname).is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_CURSOR),
                errmsg!("cursor \"%s\" already in use", curname)
            );
        }
    }

    /* ----------
     * Process the OPEN according to its type.
     * ----------
     */
    if !(*stmt).query.is_null() {
        /* ----------
         * This is an OPEN refcursor FOR SELECT ...
         *
         * We just make sure the query is planned. The real work is
         * done downstairs.
         * ----------
         */
        query = (*stmt).query;
        if (*query).plan.is_null() {
            exec_prepare_plan(estate, query, (*stmt).cursor_options);
        }
    } else if !(*stmt).dynquery.is_null() {
        /* ----------
         * This is an OPEN refcursor FOR EXECUTE ...
         * ----------
         */
        portal = exec_dynquery_with_params(
            estate,
            (*stmt).dynquery,
            (*stmt).params,
            curname,
            (*stmt).cursor_options,
        );

        /*
         * If cursor variable was NULL, store the generated portal name in it,
         * after verifying it's okay to assign to.
         *
         * Note: exec_dynquery_with_params already reset the stmt_mcontext, so
         * curname is a dangling pointer here; but testing it for nullness is
         * OK.
         */
        if curname.is_null() {
            exec_check_assignable(estate, (*stmt).curvar);
            assign_text_var(estate, curvar, (*portal).name);
        }

        return PLPGSQL_RC_OK as c_int;
    } else {
        /* ----------
         * This is an OPEN cursor
         *
         * Note: parser should already have checked that statement supplies
         * args iff cursor needs them, but we check again to be safe.
         * ----------
         */
        if !(*stmt).argquery.is_null() {
            /* ----------
             * OPEN CURSOR with args.  We fake a SELECT ... INTO ...
             * statement to evaluate the args and put 'em into the
             * internal row.
             * ----------
             */
            let mut set_args: PLpgSQL_stmt_execsql = zeroed(); /* uninitialized in the C; memset below */

            if (*curvar).cursor_explicit_argrow < 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("arguments given for cursor without arguments")
                );
            }

            memset(
                (&raw mut set_args).cast(),
                0,
                size_of::<PLpgSQL_stmt_execsql>(),
            );
            set_args.cmd_type = PLPGSQL_STMT_EXECSQL;
            set_args.lineno = (*stmt).lineno;
            set_args.sqlstmt = (*stmt).argquery;
            set_args.into = true;
            /* XXX historically this has not been STRICT */
            set_args.target = *(*estate)
                .datums
                .add((*curvar).cursor_explicit_argrow as usize)
                as *mut PLpgSQL_variable;

            if exec_stmt_execsql(estate, &raw mut set_args) != PLPGSQL_RC_OK as c_int {
                elog!(ERROR, "open cursor failed during argument processing");
            }
        } else if (*curvar).cursor_explicit_argrow >= 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("arguments required for cursor")
            );
        }

        query = (*curvar).cursor_explicit_expr;
        if (*query).plan.is_null() {
            exec_prepare_plan(estate, query, (*curvar).cursor_options);
        }
    }

    /*
     * Set up ParamListInfo for this query
     */
    paramLI = setup_param_list(estate, query);

    /*
     * Open the cursor (the paramlist will get copied into the portal)
     */
    portal =
        SPI_cursor_open_with_paramlist(curname, (*query).plan, paramLI, (*estate).readonly_func);
    if portal.is_null() {
        elog!(
            ERROR,
            "could not open cursor: %s",
            SPI_result_code_string(SPI_result)
        );
    }

    /*
     * If cursor variable was NULL, store the generated portal name in it,
     * after verifying it's okay to assign to.
     */
    if curname.is_null() {
        exec_check_assignable(estate, (*stmt).curvar);
        assign_text_var(estate, curvar, (*portal).name);
    }

    /* If we had any transient data, clean it up */
    exec_eval_cleanup(estate);
    if !stmt_mcontext.is_null() {
        MemoryContextReset(stmt_mcontext);
    }

    PLPGSQL_RC_OK as c_int
}

/* ----------
 * exec_stmt_fetch			Fetch from a cursor into a target, or just
 *							move the current position of the cursor
 * ----------
 */
unsafe fn exec_stmt_fetch(estate: *mut PLpgSQL_execstate, stmt: *mut PLpgSQL_stmt_fetch) -> c_int {
    pg_func!(exec_stmt_fetch);
    let curvar: *mut PLpgSQL_var;
    let mut how_many: c_long = (*stmt).how_many;
    let tuptab: *mut SPITupleTable;
    let portal: Portal;
    let curname: *mut c_char;
    let n: uint64;
    let oldcontext: MemoryContext;

    /* ----------
     * Get the portal of the cursor by name
     * ----------
     */
    curvar = *(*estate).datums.add((*stmt).curvar as usize) as *mut PLpgSQL_var;
    if (*curvar).isnull {
        ereport!(
            ERROR,
            errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
            errmsg!("cursor variable \"%s\" is null", (*curvar).refname)
        );
    }

    /* Use eval_mcontext for short-lived string */
    oldcontext = MemoryContextSwitchTo(get_eval_mcontext(estate));
    curname = TextDatumGetCString((*curvar).value);
    MemoryContextSwitchTo(oldcontext);

    portal = SPI_cursor_find(curname);
    if portal.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_CURSOR),
            errmsg!("cursor \"%s\" does not exist", curname)
        );
    }

    /* Calculate position for FETCH_RELATIVE or FETCH_ABSOLUTE */
    if !(*stmt).expr.is_null() {
        let mut isnull: bool = false; /* uninitialized in the C */

        /* XXX should be doing this in LONG not INT width */
        how_many = exec_eval_integer(estate, (*stmt).expr, &raw mut isnull) as c_long;

        if isnull {
            ereport!(
                ERROR,
                errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                errmsg!("relative or absolute cursor position is null")
            );
        }

        exec_eval_cleanup(estate);
    }

    if !(*stmt).is_move {
        let target: *mut PLpgSQL_variable;

        /* ----------
         * Fetch 1 tuple from the cursor
         * ----------
         */
        SPI_scroll_cursor_fetch(portal, (*stmt).direction, how_many);
        tuptab = SPI_tuptable;
        n = SPI_processed;

        /* ----------
         * Set the target appropriately.
         * ----------
         */
        target = *(*estate).datums.add((*(*stmt).target).dno as usize) as *mut PLpgSQL_variable;
        if n == 0 {
            exec_move_row(estate, target, null_mut(), (*tuptab).tupdesc);
        } else {
            exec_move_row(estate, target, *(*tuptab).vals.add(0), (*tuptab).tupdesc);
        }

        exec_eval_cleanup(estate);
        SPI_freetuptable(tuptab);
    } else {
        /* Move the cursor */
        SPI_scroll_cursor_move(portal, (*stmt).direction, how_many);
        n = SPI_processed;
    }

    /* Set the ROW_COUNT and the global FOUND variable appropriately. */
    (*estate).eval_processed = n;
    exec_set_found(estate, n != 0);

    PLPGSQL_RC_OK as c_int
}

/* ----------
 * exec_stmt_close			Close a cursor
 * ----------
 */
unsafe fn exec_stmt_close(estate: *mut PLpgSQL_execstate, stmt: *mut PLpgSQL_stmt_close) -> c_int {
    pg_func!(exec_stmt_close);
    let curvar: *mut PLpgSQL_var;
    let portal: Portal;
    let curname: *mut c_char;
    let oldcontext: MemoryContext;

    /* ----------
     * Get the portal of the cursor by name
     * ----------
     */
    curvar = *(*estate).datums.add((*stmt).curvar as usize) as *mut PLpgSQL_var;
    if (*curvar).isnull {
        ereport!(
            ERROR,
            errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
            errmsg!("cursor variable \"%s\" is null", (*curvar).refname)
        );
    }

    /* Use eval_mcontext for short-lived string */
    oldcontext = MemoryContextSwitchTo(get_eval_mcontext(estate));
    curname = TextDatumGetCString((*curvar).value);
    MemoryContextSwitchTo(oldcontext);

    portal = SPI_cursor_find(curname);
    if portal.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_CURSOR),
            errmsg!("cursor \"%s\" does not exist", curname)
        );
    }

    /* ----------
     * And close it.
     * ----------
     */
    SPI_cursor_close(portal);

    PLPGSQL_RC_OK as c_int
}

/*
 * exec_stmt_commit
 *
 * Commit the transaction.
 */
unsafe fn exec_stmt_commit(
    estate: *mut PLpgSQL_execstate,
    stmt: *mut PLpgSQL_stmt_commit,
) -> c_int {
    if (*stmt).chain {
        SPI_commit_and_chain();
    } else {
        SPI_commit();
    }

    /*
     * We need to build new simple-expression infrastructure, since the old
     * data structures are gone.
     */
    (*estate).simple_eval_estate = null_mut();
    (*estate).simple_eval_resowner = null_mut();
    plpgsql_create_econtext(estate);

    PLPGSQL_RC_OK as c_int
}

/*
 * exec_stmt_rollback
 *
 * Abort the transaction.
 */
unsafe fn exec_stmt_rollback(
    estate: *mut PLpgSQL_execstate,
    stmt: *mut PLpgSQL_stmt_rollback,
) -> c_int {
    if (*stmt).chain {
        SPI_rollback_and_chain();
    } else {
        SPI_rollback();
    }

    /*
     * We need to build new simple-expression infrastructure, since the old
     * data structures are gone.
     */
    (*estate).simple_eval_estate = null_mut();
    (*estate).simple_eval_resowner = null_mut();
    plpgsql_create_econtext(estate);

    PLPGSQL_RC_OK as c_int
}

/* ----------
 * exec_assign_expr			Put an expression's result into a variable.
 * ----------
 */
/* (Port: extern "C": plpgsql_estate_setup hands its address to the plugin.) */
unsafe extern "C" fn exec_assign_expr(
    estate: *mut PLpgSQL_execstate,
    target: *mut PLpgSQL_datum,
    expr: *mut PLpgSQL_expr,
) {
    let value: Datum;
    let mut isnull: bool = false; /* uninitialized in the C */
    let mut valtype: Oid = InvalidOid; /* uninitialized in the C */
    let mut valtypmod: int32 = 0; /* uninitialized in the C */

    /*
     * If first time through, create a plan for this expression.
     */
    if (*expr).plan.is_null() {
        exec_prepare_plan(estate, expr, 0);
    }

    value = exec_eval_expr(
        estate,
        expr,
        &raw mut isnull,
        &raw mut valtype,
        &raw mut valtypmod,
    );
    exec_assign_value(estate, target, value, isnull, valtype, valtypmod);
    exec_eval_cleanup(estate);
}

/* ----------
 * exec_assign_c_string		Put a C string into a text variable.
 *
 * We take a NULL pointer as signifying empty string, not SQL null.
 *
 * As with the underlying exec_assign_value, caller is expected to do
 * exec_eval_cleanup later.
 * ----------
 */
unsafe fn exec_assign_c_string(
    estate: *mut PLpgSQL_execstate,
    target: *mut PLpgSQL_datum,
    str: *const c_char,
) {
    let value: *mut text;
    let oldcontext: MemoryContext;

    /* Use eval_mcontext for short-lived text value */
    oldcontext = MemoryContextSwitchTo(get_eval_mcontext(estate));
    if !str.is_null() {
        value = cstring_to_text(str);
    } else {
        value = cstring_to_text(c"".as_ptr());
    }
    MemoryContextSwitchTo(oldcontext);

    exec_assign_value(
        estate,
        target,
        PointerGetDatum(value),
        false,
        TEXTOID as Oid,
        -1,
    );
}

/* ----------
 * exec_assign_value			Put a value into a target datum
 *
 * Note: in some code paths, this will leak memory in the eval_mcontext;
 * we assume that will be cleaned up later by exec_eval_cleanup.  We cannot
 * call exec_eval_cleanup here for fear of destroying the input Datum value.
 * ----------
 */
/* (Port: extern "C", as plpgsql_estate_setup hands its address to the plugin.) */
unsafe extern "C" fn exec_assign_value(
    estate: *mut PLpgSQL_execstate,
    target: *mut PLpgSQL_datum,
    mut value: Datum,
    mut isNull: bool,
    valtype: Oid,
    valtypmod: int32,
) {
    pg_func!(exec_assign_value);
    match (*target).dtype {
        PLPGSQL_DTYPE_VAR | PLPGSQL_DTYPE_PROMISE => {
            /*
             * Target is a variable
             */
            let var: *mut PLpgSQL_var = target as *mut PLpgSQL_var;
            let mut newvalue: Datum;

            newvalue = exec_cast_value(
                estate,
                value,
                &raw mut isNull,
                valtype,
                valtypmod,
                (*(*var).datatype).typoid,
                (*(*var).datatype).atttypmod,
            );

            if isNull && (*var).notnull {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                    errmsg!(
                        "null value cannot be assigned to variable \"%s\" declared NOT NULL",
                        (*var).refname
                    )
                );
            }

            /*
             * If type is by-reference, copy the new value (which is
             * probably in the eval_mcontext) into the procedure's main
             * memory context.  But if it's a read/write reference to an
             * expanded object, no physical copy needs to happen; at most
             * we need to reparent the object's memory context.
             *
             * If it's an array, we force the value to be stored in R/W
             * expanded form.  This wins if the function later does, say,
             * a lot of array subscripting operations on the variable, and
             * otherwise might lose.  We might need to use a different
             * heuristic, but it's too soon to tell.  Also, are there
             * cases where it'd be useful to force non-array values into
             * expanded form?
             */
            if !(*(*var).datatype).typbyval && !isNull {
                if (*(*var).datatype).typisarray
                    && !VARATT_IS_EXTERNAL_EXPANDED_RW(DatumGetPointer(newvalue))
                {
                    /* array and not already R/W, so apply expand_array */
                    newvalue = expand_array(newvalue, (*estate).datum_context, null_mut());
                } else {
                    /* else transfer value if R/W, else just datumCopy */
                    newvalue = datumTransfer(newvalue, false, (*(*var).datatype).typlen as c_int);
                }
            }

            /*
             * Now free the old value, if any, and assign the new one. But
             * skip the assignment if old and new values are the same.
             * Note that for expanded objects, this test is necessary and
             * cannot reliably be made any earlier; we have to be looking
             * at the object's standard R/W pointer to be sure pointer
             * equality is meaningful.
             *
             * Also, if it's a promise variable, we should disarm the
             * promise in any case --- otherwise, assigning null to an
             * armed promise variable would fail to disarm the promise.
             */
            if (*var).value != newvalue || (*var).isnull || isNull {
                assign_simple_var(
                    estate,
                    var,
                    newvalue,
                    isNull,
                    !(*(*var).datatype).typbyval && !isNull,
                );
            } else {
                (*var).promise = PLPGSQL_PROMISE_NONE;
            }
        }

        PLPGSQL_DTYPE_ROW => {
            /*
             * Target is a row variable
             */
            let row: *mut PLpgSQL_row = target as *mut PLpgSQL_row;

            if isNull {
                /* If source is null, just assign nulls to the row */
                exec_move_row(estate, row as *mut PLpgSQL_variable, null_mut(), null_mut());
            } else {
                /* Source must be of RECORD or composite type */
                if !type_is_rowtype(valtype) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DATATYPE_MISMATCH),
                        errmsg!("cannot assign non-composite value to a row variable")
                    );
                }
                exec_move_row_from_datum(estate, row as *mut PLpgSQL_variable, value);
            }
        }

        PLPGSQL_DTYPE_REC => {
            /*
             * Target is a record variable
             */
            let rec: *mut PLpgSQL_rec = target as *mut PLpgSQL_rec;

            if isNull {
                if (*rec).notnull {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                        errmsg!(
                            "null value cannot be assigned to variable \"%s\" declared NOT NULL",
                            (*rec).refname
                        )
                    );
                }

                /* Set variable to a simple NULL */
                exec_move_row(estate, rec as *mut PLpgSQL_variable, null_mut(), null_mut());
            } else {
                /* Source must be of RECORD or composite type */
                if !type_is_rowtype(valtype) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DATATYPE_MISMATCH),
                        errmsg!("cannot assign non-composite value to a record variable")
                    );
                }
                exec_move_row_from_datum(estate, rec as *mut PLpgSQL_variable, value);
            }
        }

        PLPGSQL_DTYPE_RECFIELD => {
            /*
             * Target is a field of a record
             */
            let recfield: *mut PLpgSQL_recfield = target as *mut PLpgSQL_recfield;
            let rec: *mut PLpgSQL_rec;
            let mut erh: *mut ExpandedRecordHeader;

            rec = *(*estate).datums.add((*recfield).recparentno as usize) as *mut PLpgSQL_rec;
            erh = (*rec).erh;

            /*
             * If record variable is NULL, instantiate it if it has a
             * named composite type, else complain.  (This won't change
             * the logical state of the record, but if we successfully
             * assign below, the unassigned fields will all become NULLs.)
             */
            if erh.is_null() {
                instantiate_empty_record_variable(estate, rec);
                erh = (*rec).erh;
            }

            /*
             * Look up the field's properties if we have not already, or
             * if the tuple descriptor ID changed since last time.
             */
            if unlikely((*recfield).rectupledescid != (*erh).er_tupdesc_id) {
                if !expanded_record_lookup_field(
                    erh,
                    (*recfield).fieldname,
                    &raw mut (*recfield).finfo,
                ) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_UNDEFINED_COLUMN),
                        errmsg!(
                            "record \"%s\" has no field \"%s\"",
                            (*rec).refname,
                            (*recfield).fieldname
                        )
                    );
                }
                (*recfield).rectupledescid = (*erh).er_tupdesc_id;
            }

            /* Cast the new value to the right type, if needed. */
            value = exec_cast_value(
                estate,
                value,
                &raw mut isNull,
                valtype,
                valtypmod,
                (*recfield).finfo.ftypeid,
                (*recfield).finfo.ftypmod,
            );

            /*
             * Edge case: the cast step can run user-defined code, which
             * could call the current plpgsql function recursively, and
             * potentially change the recfield datum underneath us.  If we
             * see the tupdesc ID change, repeat the lookup, and allow it
             * so long as the field datatype didn't change.
             */
            if unlikely((*recfield).rectupledescid != (*erh).er_tupdesc_id) {
                let save_finfo: ExpandedRecordFieldInfo = (*recfield).finfo;

                if !expanded_record_lookup_field(
                    erh,
                    (*recfield).fieldname,
                    &raw mut (*recfield).finfo,
                ) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_UNDEFINED_COLUMN),
                        errmsg!(
                            "record \"%s\" has no field \"%s\"",
                            (*rec).refname,
                            (*recfield).fieldname
                        )
                    );
                }
                (*recfield).rectupledescid = (*erh).er_tupdesc_id;
                if save_finfo.ftypeid != (*recfield).finfo.ftypeid
                    || save_finfo.ftypmod != (*recfield).finfo.ftypmod
                {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "record \"%s\" field \"%s\" changed type during assignment",
                            (*rec).refname,
                            (*recfield).fieldname
                        )
                    );
                }
            }

            /* We don't support assignments to system columns. */
            if (*recfield).finfo.fnumber <= 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "cannot assign to system column \"%s\"",
                        (*recfield).fieldname
                    )
                );
            }

            /* All OK, assign it. */
            expanded_record_set_field(
                erh,
                (*recfield).finfo.fnumber,
                value,
                isNull,
                !(*estate).atomic,
            );
        }

        _ => {
            elog!(ERROR, "unrecognized dtype: %d", (*target).dtype as c_int);
        }
    }
}

/*
 * exec_eval_datum				Get current value of a PLpgSQL_datum
 *
 * The type oid, typmod, value in Datum format, and null flag are returned.
 *
 * At present this doesn't handle PLpgSQL_expr datums; that's not needed
 * because we never pass references to such datums to SPI.
 *
 * NOTE: the returned Datum points right at the stored value in the case of
 * pass-by-reference datatypes.  Generally callers should take care not to
 * modify the stored value.  Some callers intentionally manipulate variables
 * referenced by R/W expanded pointers, though; it is those callers'
 * responsibility that the results are semantically OK.
 *
 * In some cases we have to palloc a return value, and in such cases we put
 * it into the estate's eval_mcontext.
 */
/* (Port: extern "C", as plpgsql_estate_setup hands its address to the plugin.) */
unsafe extern "C" fn exec_eval_datum(
    estate: *mut PLpgSQL_execstate,
    datum: *mut PLpgSQL_datum,
    typeid: *mut Oid,
    typetypmod: *mut int32,
    value: *mut Datum,
    isnull: *mut bool,
) {
    pg_func!(exec_eval_datum);
    let oldcontext: MemoryContext;

    match (*datum).dtype {
        /* (Port: the C's PROMISE case falls through to VAR: an or-pattern.) */
        PLPGSQL_DTYPE_PROMISE | PLPGSQL_DTYPE_VAR => {
            if (*datum).dtype == PLPGSQL_DTYPE_PROMISE {
                /* fulfill promise if needed, then handle like regular var */
                plpgsql_fulfill_promise(estate, datum as *mut PLpgSQL_var);

                /* pg_fallthrough; */
            }

            {
                let var: *mut PLpgSQL_var = datum as *mut PLpgSQL_var;

                *typeid = (*(*var).datatype).typoid;
                *typetypmod = (*(*var).datatype).atttypmod;
                *value = (*var).value;
                *isnull = (*var).isnull;
            }
        }

        PLPGSQL_DTYPE_ROW => {
            let row: *mut PLpgSQL_row = datum as *mut PLpgSQL_row;
            let tup: HeapTuple;

            /* We get here if there are multiple OUT parameters */
            if (*row).rowtupdesc.is_null() {
                /* should not happen */
                elog!(ERROR, "row variable has no tupdesc");
            }
            /* Make sure we have a valid type/typmod setting */
            BlessTupleDesc((*row).rowtupdesc);
            oldcontext = MemoryContextSwitchTo(get_eval_mcontext(estate));
            tup = make_tuple_from_row(estate, row, (*row).rowtupdesc);
            if tup.is_null() {
                /* should not happen */
                elog!(ERROR, "row not compatible with its own tupdesc");
            }
            *typeid = (*(*row).rowtupdesc).tdtypeid;
            *typetypmod = (*(*row).rowtupdesc).tdtypmod;
            *value = HeapTupleGetDatum(tup);
            *isnull = false;
            MemoryContextSwitchTo(oldcontext);
        }

        PLPGSQL_DTYPE_REC => {
            let rec: *mut PLpgSQL_rec = datum as *mut PLpgSQL_rec;

            if (*rec).erh.is_null() {
                /* Treat uninstantiated record as a simple NULL */
                *value = 0 as Datum;
                *isnull = true;
                /* Report variable's declared type */
                *typeid = (*rec).rectypeid;
                *typetypmod = -1;
            } else {
                if ExpandedRecordIsEmpty((*rec).erh) {
                    /* Empty record is also a NULL */
                    *value = 0 as Datum;
                    *isnull = true;
                } else {
                    *value = ExpandedRecordGetDatum((*rec).erh);
                    *isnull = false;
                }
                if (*rec).rectypeid != RECORDOID as Oid {
                    /* Report variable's declared type, if not RECORD */
                    *typeid = (*rec).rectypeid;
                    *typetypmod = -1;
                } else {
                    /* Report record's actual type if declared RECORD */
                    *typeid = (*(*rec).erh).er_typeid;
                    *typetypmod = (*(*rec).erh).er_typmod;
                }
            }
        }

        PLPGSQL_DTYPE_RECFIELD => {
            let recfield: *mut PLpgSQL_recfield = datum as *mut PLpgSQL_recfield;
            let rec: *mut PLpgSQL_rec;
            let mut erh: *mut ExpandedRecordHeader;

            rec = *(*estate).datums.add((*recfield).recparentno as usize) as *mut PLpgSQL_rec;
            erh = (*rec).erh;

            /*
             * If record variable is NULL, instantiate it if it has a
             * named composite type, else complain.  (This won't change
             * the logical state of the record: it's still NULL.)
             */
            if erh.is_null() {
                instantiate_empty_record_variable(estate, rec);
                erh = (*rec).erh;
            }

            /*
             * Look up the field's properties if we have not already, or
             * if the tuple descriptor ID changed since last time.
             */
            if unlikely((*recfield).rectupledescid != (*erh).er_tupdesc_id) {
                if !expanded_record_lookup_field(
                    erh,
                    (*recfield).fieldname,
                    &raw mut (*recfield).finfo,
                ) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_UNDEFINED_COLUMN),
                        errmsg!(
                            "record \"%s\" has no field \"%s\"",
                            (*rec).refname,
                            (*recfield).fieldname
                        )
                    );
                }
                (*recfield).rectupledescid = (*erh).er_tupdesc_id;
            }

            /* Report type data. */
            *typeid = (*recfield).finfo.ftypeid;
            *typetypmod = (*recfield).finfo.ftypmod;

            /* And fetch the field value. */
            *value = expanded_record_get_field(erh, (*recfield).finfo.fnumber, isnull);
        }

        _ => {
            elog!(ERROR, "unrecognized dtype: %d", (*datum).dtype as c_int);
        }
    }
}

/*
 * plpgsql_exec_get_datum_type				Get datatype of a PLpgSQL_datum
 *
 * This is the same logic as in exec_eval_datum, but we skip acquiring
 * the actual value of the variable.  Also, needn't support DTYPE_ROW.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_exec_get_datum_type(
    estate: *mut PLpgSQL_execstate,
    datum: *mut PLpgSQL_datum,
) -> Oid {
    pg_func!(plpgsql_exec_get_datum_type);
    let typeid: Oid;

    match (*datum).dtype {
        PLPGSQL_DTYPE_VAR | PLPGSQL_DTYPE_PROMISE => {
            let var: *mut PLpgSQL_var = datum as *mut PLpgSQL_var;

            typeid = (*(*var).datatype).typoid;
        }

        PLPGSQL_DTYPE_REC => {
            let rec: *mut PLpgSQL_rec = datum as *mut PLpgSQL_rec;

            if (*rec).erh.is_null() || (*rec).rectypeid != RECORDOID as Oid {
                /* Report variable's declared type */
                typeid = (*rec).rectypeid;
            } else {
                /* Report record's actual type if declared RECORD */
                typeid = (*(*rec).erh).er_typeid;
            }
        }

        PLPGSQL_DTYPE_RECFIELD => {
            let recfield: *mut PLpgSQL_recfield = datum as *mut PLpgSQL_recfield;
            let rec: *mut PLpgSQL_rec;

            rec = *(*estate).datums.add((*recfield).recparentno as usize) as *mut PLpgSQL_rec;

            /*
             * If record variable is NULL, instantiate it if it has a
             * named composite type, else complain.  (This won't change
             * the logical state of the record: it's still NULL.)
             */
            if (*rec).erh.is_null() {
                instantiate_empty_record_variable(estate, rec);
            }

            /*
             * Look up the field's properties if we have not already, or
             * if the tuple descriptor ID changed since last time.
             */
            if unlikely((*recfield).rectupledescid != (*(*rec).erh).er_tupdesc_id) {
                if !expanded_record_lookup_field(
                    (*rec).erh,
                    (*recfield).fieldname,
                    &raw mut (*recfield).finfo,
                ) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_UNDEFINED_COLUMN),
                        errmsg!(
                            "record \"%s\" has no field \"%s\"",
                            (*rec).refname,
                            (*recfield).fieldname
                        )
                    );
                }
                (*recfield).rectupledescid = (*(*rec).erh).er_tupdesc_id;
            }

            typeid = (*recfield).finfo.ftypeid;
        }

        _ => {
            elog!(ERROR, "unrecognized dtype: %d", (*datum).dtype as c_int);
            /* typeid = InvalidOid;	keep compiler quiet */
        }
    }

    typeid
}

/*
 * plpgsql_exec_get_datum_type_info			Get datatype etc of a PLpgSQL_datum
 *
 * An extended version of plpgsql_exec_get_datum_type, which also retrieves the
 * typmod and collation of the datum.  Note however that we don't report the
 * possibly-mutable typmod of RECORD values, but say -1 always.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plpgsql_exec_get_datum_type_info(
    estate: *mut PLpgSQL_execstate,
    datum: *mut PLpgSQL_datum,
    typeId: *mut Oid,
    typMod: *mut int32,
    collation: *mut Oid,
) {
    pg_func!(plpgsql_exec_get_datum_type_info);
    match (*datum).dtype {
        PLPGSQL_DTYPE_VAR | PLPGSQL_DTYPE_PROMISE => {
            let var: *mut PLpgSQL_var = datum as *mut PLpgSQL_var;

            *typeId = (*(*var).datatype).typoid;
            *typMod = (*(*var).datatype).atttypmod;
            *collation = (*(*var).datatype).collation;
        }

        PLPGSQL_DTYPE_REC => {
            let rec: *mut PLpgSQL_rec = datum as *mut PLpgSQL_rec;

            if (*rec).erh.is_null() || (*rec).rectypeid != RECORDOID as Oid {
                /* Report variable's declared type */
                *typeId = (*rec).rectypeid;
                *typMod = -1;
            } else {
                /* Report record's actual type if declared RECORD */
                *typeId = (*(*rec).erh).er_typeid;
                /* do NOT return the mutable typmod of a RECORD variable */
                *typMod = -1;
            }
            /* composite types are never collatable */
            *collation = InvalidOid;
        }

        PLPGSQL_DTYPE_RECFIELD => {
            let recfield: *mut PLpgSQL_recfield = datum as *mut PLpgSQL_recfield;
            let rec: *mut PLpgSQL_rec;

            rec = *(*estate).datums.add((*recfield).recparentno as usize) as *mut PLpgSQL_rec;

            /*
             * If record variable is NULL, instantiate it if it has a
             * named composite type, else complain.  (This won't change
             * the logical state of the record: it's still NULL.)
             */
            if (*rec).erh.is_null() {
                instantiate_empty_record_variable(estate, rec);
            }

            /*
             * Look up the field's properties if we have not already, or
             * if the tuple descriptor ID changed since last time.
             */
            if unlikely((*recfield).rectupledescid != (*(*rec).erh).er_tupdesc_id) {
                if !expanded_record_lookup_field(
                    (*rec).erh,
                    (*recfield).fieldname,
                    &raw mut (*recfield).finfo,
                ) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_UNDEFINED_COLUMN),
                        errmsg!(
                            "record \"%s\" has no field \"%s\"",
                            (*rec).refname,
                            (*recfield).fieldname
                        )
                    );
                }
                (*recfield).rectupledescid = (*(*rec).erh).er_tupdesc_id;
            }

            *typeId = (*recfield).finfo.ftypeid;
            *typMod = (*recfield).finfo.ftypmod;
            *collation = (*recfield).finfo.fcollation;
        }

        _ => {
            elog!(ERROR, "unrecognized dtype: %d", (*datum).dtype as c_int);
            /* *typeId = InvalidOid;	keep compiler quiet */
            /* *typMod = -1; */
            /* *collation = InvalidOid; */
        }
    }
}

/* ----------
 * exec_eval_integer		Evaluate an expression, coerce result to int4
 *
 * Note we do not do exec_eval_cleanup here; the caller must do it at
 * some later point.  (We do this because the caller may be holding the
 * results of other, pass-by-reference, expression evaluations, such as
 * an array value to be subscripted.)
 * ----------
 */
unsafe fn exec_eval_integer(
    estate: *mut PLpgSQL_execstate,
    expr: *mut PLpgSQL_expr,
    isNull: *mut bool,
) -> c_int {
    let mut exprdatum: Datum;
    let mut exprtypeid: Oid = InvalidOid; /* uninitialized in the C */
    let mut exprtypmod: int32 = 0; /* uninitialized in the C */

    exprdatum = exec_eval_expr(
        estate,
        expr,
        isNull,
        &raw mut exprtypeid,
        &raw mut exprtypmod,
    );
    exprdatum = exec_cast_value(
        estate,
        exprdatum,
        isNull,
        exprtypeid,
        exprtypmod,
        INT4OID as Oid,
        -1,
    );
    DatumGetInt32(exprdatum)
}

/* ----------
 * exec_eval_boolean		Evaluate an expression, coerce result to bool
 *
 * Note we do not do exec_eval_cleanup here; the caller must do it at
 * some later point.
 * ----------
 */
unsafe fn exec_eval_boolean(
    estate: *mut PLpgSQL_execstate,
    expr: *mut PLpgSQL_expr,
    isNull: *mut bool,
) -> bool {
    let mut exprdatum: Datum;
    let mut exprtypeid: Oid = InvalidOid; /* uninitialized in the C */
    let mut exprtypmod: int32 = 0; /* uninitialized in the C */

    exprdatum = exec_eval_expr(
        estate,
        expr,
        isNull,
        &raw mut exprtypeid,
        &raw mut exprtypmod,
    );
    exprdatum = exec_cast_value(
        estate,
        exprdatum,
        isNull,
        exprtypeid,
        exprtypmod,
        BOOLOID as Oid,
        -1,
    );
    DatumGetBool(exprdatum)
}

/* ----------
 * exec_eval_expr			Evaluate an expression and return
 *					the result Datum, along with data type/typmod.
 *
 * NOTE: caller must do exec_eval_cleanup when done with the Datum.
 * ----------
 */
unsafe fn exec_eval_expr(
    estate: *mut PLpgSQL_execstate,
    expr: *mut PLpgSQL_expr,
    isNull: *mut bool,
    rettype: *mut Oid,
    rettypmod: *mut int32,
) -> Datum {
    pg_func!(exec_eval_expr);
    let mut result: Datum = 0 as Datum;
    let rc: c_int;
    let attr: Form_pg_attribute;

    /*
     * If first time through, create a plan for this expression.
     */
    if (*expr).plan.is_null() {
        exec_prepare_plan(estate, expr, CURSOR_OPT_PARALLEL_OK);
    }

    /*
     * If this is a simple expression, bypass SPI and use the executor
     * directly
     */
    if exec_eval_simple_expr(estate, expr, &raw mut result, isNull, rettype, rettypmod) {
        return result;
    }

    /*
     * Else do it the hard way via exec_run_select
     */
    rc = exec_run_select(estate, expr, 0, null_mut());
    if rc != SPI_OK_SELECT {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("query did not return data"),
            errcontext!("query: %s", (*expr).query)
        );
    }

    /*
     * Check that the expression returns exactly one column...
     */
    if (*(*(*estate).eval_tuptable).tupdesc).natts != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg_plural!(
                "query returned %d column",
                "query returned %d columns",
                (*(*(*estate).eval_tuptable).tupdesc).natts as c_ulong,
                (*(*(*estate).eval_tuptable).tupdesc).natts
            ),
            errcontext!("query: %s", (*expr).query)
        );
    }

    /*
     * ... and get the column's datatype.
     */
    attr = TupleDescAttr((*(*estate).eval_tuptable).tupdesc, 0);
    *rettype = (*attr).atttypid;
    *rettypmod = (*attr).atttypmod;

    /*
     * If there are no rows selected, the result is a NULL of that type.
     */
    if (*estate).eval_processed == 0 {
        *isNull = true;
        return 0 as Datum;
    }

    /*
     * Check that the expression returned no more than one row.
     */
    if (*estate).eval_processed != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_CARDINALITY_VIOLATION),
            errmsg!("query returned more than one row"),
            errcontext!("query: %s", (*expr).query)
        );
    }

    /*
     * Return the single result Datum.
     */
    SPI_getbinval(
        *(*(*estate).eval_tuptable).vals.add(0),
        (*(*estate).eval_tuptable).tupdesc,
        1,
        isNull,
    )
}

/* ----------
 * exec_run_select			Execute a select query
 *
 * Note: passing maxtuples different from 0 ("return all tuples") is
 * deprecated because it will prevent parallel execution of the query.
 * However, we retain the parameter in case we need it someday.
 * ----------
 */
unsafe fn exec_run_select(
    estate: *mut PLpgSQL_execstate,
    expr: *mut PLpgSQL_expr,
    maxtuples: c_long,
    portalP: *mut Portal,
) -> c_int {
    pg_func!(exec_run_select);
    let paramLI: ParamListInfo;
    let rc: c_int;

    /*
     * On the first call for this expression generate the plan.
     *
     * If we don't need to return a portal, then we're just going to execute
     * the query immediately, which means it's OK to use a parallel plan, even
     * if the number of rows being fetched is limited.  If we do need to
     * return a portal (i.e., this is for a FOR loop), the user's code might
     * invoke additional operations inside the FOR loop, making parallel query
     * unsafe.  In any case, we don't expect any cursor operations to be done,
     * so specify NO_SCROLL for efficiency and semantic safety.
     */
    if (*expr).plan.is_null() {
        let mut cursorOptions: c_int = CURSOR_OPT_NO_SCROLL;

        if portalP.is_null() {
            cursorOptions |= CURSOR_OPT_PARALLEL_OK;
        }
        exec_prepare_plan(estate, expr, cursorOptions);
    }

    /*
     * Set up ParamListInfo to pass to executor
     */
    paramLI = setup_param_list(estate, expr);

    /*
     * If a portal was requested, put the query and paramlist into the portal
     */
    if !portalP.is_null() {
        *portalP =
            SPI_cursor_open_with_paramlist(null(), (*expr).plan, paramLI, (*estate).readonly_func);
        if (*portalP).is_null() {
            elog!(
                ERROR,
                "could not open implicit cursor for query \"%s\": %s",
                (*expr).query,
                SPI_result_code_string(SPI_result)
            );
        }
        exec_eval_cleanup(estate);
        return SPI_OK_CURSOR;
    }

    /*
     * Execute the query
     */
    rc = SPI_execute_plan_with_paramlist((*expr).plan, paramLI, (*estate).readonly_func, maxtuples);
    if rc != SPI_OK_SELECT {
        /*
         * SELECT INTO deserves a special error message, because "query is not
         * a SELECT" is not very helpful in that case.
         */
        if rc == SPI_OK_SELINTO {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("query is SELECT INTO, but it should be plain SELECT"),
                errcontext!("query: %s", (*expr).query)
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("query is not a SELECT"),
                errcontext!("query: %s", (*expr).query)
            );
        }
    }

    /* Save query results for eventual cleanup */
    Assert!((*estate).eval_tuptable.is_null());
    (*estate).eval_tuptable = SPI_tuptable;
    (*estate).eval_processed = SPI_processed;

    rc
}

/*
 * exec_for_query --- execute body of FOR loop for each row from a portal
 *
 * Used by exec_stmt_fors, exec_stmt_forc and exec_stmt_dynfors
 */
unsafe fn exec_for_query(
    estate: *mut PLpgSQL_execstate,
    stmt: *mut PLpgSQL_stmt_forq,
    portal: Portal,
    mut prefetch_ok: bool,
) -> c_int {
    let var: *mut PLpgSQL_variable;
    let mut tuptab: *mut SPITupleTable;
    let mut found: bool = false;
    let mut rc: c_int = PLPGSQL_RC_OK as c_int;
    let mut previous_id: uint64 = INVALID_TUPLEDESC_IDENTIFIER;
    let mut tupdescs_match: bool = true;
    let mut n: uint64;

    /* Fetch loop variable's datum entry */
    var = *(*estate).datums.add((*(*stmt).var).dno as usize) as *mut PLpgSQL_variable;

    /*
     * Make sure the portal doesn't get closed by the user statements we
     * execute.
     */
    PinPortal(portal);

    /*
     * In a non-atomic context, we dare not prefetch, even if it would
     * otherwise be safe.  Aside from any semantic hazards that that might
     * create, if we prefetch toasted data and then the user commits the
     * transaction, the toast references could turn into dangling pointers.
     * (Rows we haven't yet fetched from the cursor are safe, because the
     * PersistHoldablePortal mechanism handles this scenario.)
     */
    if !(*estate).atomic {
        prefetch_ok = false;
    }

    /*
     * Fetch the initial tuple(s).  If prefetching is allowed then we grab a
     * few more rows to avoid multiple trips through executor startup
     * overhead.
     */
    SPI_cursor_fetch(portal, true, if prefetch_ok { 10 } else { 1 });
    tuptab = SPI_tuptable;
    n = SPI_processed;

    /*
     * If the query didn't return any rows, set the target to NULL and fall
     * through with found = false.
     */
    if n == 0 {
        exec_move_row(estate, var, null_mut(), (*tuptab).tupdesc);
        exec_eval_cleanup(estate);
    } else {
        found = true; /* processed at least one tuple */
    }

    /*
     * Now do the loop
     *
     * (Port: the C's `goto loop_exit` out of both loops is a break out of
     * the labelled block 'loop_exit, which ends where the C's label stands.)
     */
    'loop_exit: {
        while n > 0 {
            let mut i: uint64;

            i = 0;
            while i < n {
                /*
                 * Assign the tuple to the target.  Here, because we know that all
                 * loop iterations should be assigning the same tupdesc, we can
                 * optimize away repeated creations of expanded records with
                 * identical tupdescs.  Testing for changes of er_tupdesc_id is
                 * reliable even if the loop body contains assignments that
                 * replace the target's value entirely, because it's assigned from
                 * a process-global counter.  The case where the tupdescs don't
                 * match could possibly be handled more efficiently than this
                 * coding does, but it's not clear extra effort is worthwhile.
                 */
                if (*var).dtype == PLPGSQL_DTYPE_REC {
                    let rec: *mut PLpgSQL_rec = var as *mut PLpgSQL_rec;

                    if !(*rec).erh.is_null()
                        && (*(*rec).erh).er_tupdesc_id == previous_id
                        && tupdescs_match
                    {
                        /* Only need to assign a new tuple value */
                        expanded_record_set_tuple(
                            (*rec).erh,
                            *(*tuptab).vals.add(i as usize),
                            true,
                            !(*estate).atomic,
                        );
                    } else {
                        /*
                         * First time through, or var's tupdesc changed in loop,
                         * or we have to do it the hard way because type coercion
                         * is needed.
                         */
                        exec_move_row(
                            estate,
                            var,
                            *(*tuptab).vals.add(i as usize),
                            (*tuptab).tupdesc,
                        );

                        /*
                         * Check to see if physical assignment is OK next time.
                         * Once the tupdesc comparison has failed once, we don't
                         * bother rechecking in subsequent loop iterations.
                         */
                        if tupdescs_match {
                            tupdescs_match = (*rec).rectypeid == RECORDOID as Oid
                                || (*rec).rectypeid == (*(*tuptab).tupdesc).tdtypeid
                                || compatible_tupdescs(
                                    (*tuptab).tupdesc,
                                    expanded_record_get_tupdesc((*rec).erh),
                                );
                        }
                        previous_id = (*(*rec).erh).er_tupdesc_id;
                    }
                } else {
                    exec_move_row(
                        estate,
                        var,
                        *(*tuptab).vals.add(i as usize),
                        (*tuptab).tupdesc,
                    );
                }

                exec_eval_cleanup(estate);

                /*
                 * Execute the statements
                 */
                rc = exec_stmts(estate, (*stmt).body);

                LOOP_RC_PROCESSING!(estate, rc, (*stmt).label, break 'loop_exit);

                i += 1;
            }

            SPI_freetuptable(tuptab);

            /*
             * Fetch more tuples.  If prefetching is allowed, grab 50 at a time.
             */
            SPI_cursor_fetch(portal, true, if prefetch_ok { 50 } else { 1 });
            tuptab = SPI_tuptable;
            n = SPI_processed;
        }
    }
    /* loop_exit: */

    /*
     * Release last group of tuples (if any)
     */
    SPI_freetuptable(tuptab);

    UnpinPortal(portal);

    /*
     * Set the FOUND variable to indicate the result of executing the loop
     * (namely, whether we looped one or more times). This must be set last so
     * that it does not interfere with the value of the FOUND variable inside
     * the loop processing itself.
     */
    exec_set_found(estate, found);

    rc
}

/* ----------
 * exec_eval_simple_expr -		Evaluate a simple expression returning
 *								a Datum by directly calling ExecEvalExpr().
 *
 * If successful, store results into *result, *isNull, *rettype, *rettypmod
 * and return true.  If the expression cannot be handled by simple evaluation,
 * return false.
 *
 * Because we only store one execution tree for a simple expression, we
 * can't handle recursion cases.  So, if we see the tree is already busy
 * with an evaluation in the current xact, we just return false and let the
 * caller run the expression the hard way.  (Other alternatives such as
 * creating a new tree for a recursive call either introduce memory leaks,
 * or add enough bookkeeping to be doubtful wins anyway.)  Another case that
 * is covered by the expr_simple_in_use test is where a previous execution
 * of the tree was aborted by an error: the tree may contain bogus state
 * so we dare not re-use it.
 *
 * It is possible that we'd need to replan a simple expression; for example,
 * someone might redefine a SQL function that had been inlined into the simple
 * expression.  That cannot cause a simple expression to become non-simple (or
 * vice versa), but we do have to handle replacing the expression tree.
 *
 * Note: if pass-by-reference, the result is in the eval_mcontext.
 * It will be freed when exec_eval_cleanup is done.
 * ----------
 */
unsafe fn exec_eval_simple_expr(
    estate: *mut PLpgSQL_execstate,
    expr: *mut PLpgSQL_expr,
    result: *mut Datum,
    isNull: *mut bool,
    rettype: *mut Oid,
    rettypmod: *mut int32,
) -> bool {
    let econtext: *mut ExprContext = (*estate).eval_econtext;
    let curlxid: LocalTransactionId = (*MyProc).vxid.lxid;
    let paramLI: ParamListInfo;
    let save_setup_arg: *mut c_void;
    let need_snapshot: bool;
    let mut oldcontext: MemoryContext;

    /*
     * Forget it if expression wasn't simple before.
     */
    if (*expr).expr_simple_expr.is_null() {
        return false;
    }

    /*
     * If expression is in use in current xact, don't touch it.
     */
    if unlikely((*expr).expr_simple_in_use) && (*expr).expr_simple_lxid == curlxid {
        return false;
    }

    /*
     * Ensure that there's a portal-level snapshot, in case this simple
     * expression is the first thing evaluated after a COMMIT or ROLLBACK.
     * We'd have to do this anyway before executing the expression, so we
     * might as well do it now to ensure that any possible replanning doesn't
     * need to take a new snapshot.
     */
    EnsurePortalSnapshotExists();

    /*
     * Check to see if the cached plan has been invalidated.  If not, and this
     * is the first use in the current transaction, save a plan refcount in
     * the simple-expression resowner.
     */
    if likely(CachedPlanIsSimplyValid(
        (*expr).expr_simple_plansource,
        (*expr).expr_simple_plan,
        if (*expr).expr_simple_plan_lxid != curlxid {
            (*estate).simple_eval_resowner
        } else {
            null_mut()
        },
    )) {
        /*
         * It's still good, so just remember that we have a refcount on the
         * plan in the current transaction.  (If we already had one, this
         * assignment is a no-op.)
         */
        (*expr).expr_simple_plan_lxid = curlxid;
    } else {
        /* Need to replan */
        let cplan: *mut CachedPlan;

        /*
         * If we have a valid refcount on some previous version of the plan,
         * release it, so we don't leak plans intra-transaction.
         */
        if (*expr).expr_simple_plan_lxid == curlxid {
            ReleaseCachedPlan((*expr).expr_simple_plan, (*estate).simple_eval_resowner);
        }

        /*
         * Reset to "not simple" to leave sane state (with no dangling
         * pointers) in case we fail while replanning.  We'll need to
         * re-determine simplicity and R/W optimizability anyway, since those
         * could change with the new plan.  expr_simple_plansource can be left
         * alone however, as that cannot move.
         */
        (*expr).expr_simple_expr = null_mut();
        (*expr).expr_rwopt = PLPGSQL_RWOPT_UNKNOWN;
        (*expr).expr_rw_param = null_mut();
        (*expr).expr_simple_plan = null_mut();
        (*expr).expr_simple_plan_lxid = InvalidLocalTransactionId as LocalTransactionId;

        /* Do the replanning work in the eval_mcontext */
        oldcontext = MemoryContextSwitchTo(get_eval_mcontext(estate));
        cplan = SPI_plan_get_cached_plan((*expr).plan);
        MemoryContextSwitchTo(oldcontext);

        /*
         * We can't get a failure here, because the number of
         * CachedPlanSources in the SPI plan can't change from what
         * exec_simple_check_plan saw; it's a property of the raw parsetree
         * generated from the query text.
         */
        Assert!(!cplan.is_null());

        /*
         * Recheck exec_is_simple_query, which could now report false in
         * edge-case scenarios such as a non-SRF having been replaced with a
         * SRF.  Also recheck CachedPlanAllowsSimpleValidityCheck, just to be
         * sure.  If either test fails, cope by declaring the plan to be
         * non-simple.  On success, we'll acquire a refcount on the new plan,
         * stored in simple_eval_resowner.
         */
        if exec_is_simple_query(expr)
            && CachedPlanAllowsSimpleValidityCheck(
                (*expr).expr_simple_plansource,
                cplan,
                (*estate).simple_eval_resowner,
            )
        {
            /* Remember that we have the refcount */
            (*expr).expr_simple_plan = cplan;
            (*expr).expr_simple_plan_lxid = curlxid;
        } else {
            /* Release SPI_plan_get_cached_plan's refcount */
            ReleaseCachedPlan(cplan, CurrentResourceOwner);
            return false;
        }

        /*
         * SPI_plan_get_cached_plan acquired a plan refcount stored in the
         * active resowner.  We don't need that anymore, so release it.
         */
        ReleaseCachedPlan(cplan, CurrentResourceOwner);

        /* Extract desired scalar expression from cached plan */
        exec_save_simple_expr(expr, cplan);
    }

    /*
     * Pass back previously-determined result type.
     */
    *rettype = (*expr).expr_simple_type;
    *rettypmod = (*expr).expr_simple_typmod;

    /*
     * Set up ParamListInfo to pass to executor.  For safety, save and restore
     * estate->paramLI->parserSetupArg around our use of the param list.
     */
    paramLI = (*estate).paramLI;
    save_setup_arg = (*paramLI).parserSetupArg;

    /*
     * We can skip using setup_param_list() in favor of just doing this
     * unconditionally, because there's no need for the optimization of
     * possibly setting ecxt_param_list_info to NULL; we've already forced use
     * of a generic plan.
     */
    (*paramLI).parserSetupArg = expr as *mut c_void;
    (*econtext).ecxt_param_list_info = paramLI;

    /*
     * Prepare the expression for execution, if it's not been done already in
     * the current transaction.  (This will be forced to happen if we called
     * exec_save_simple_expr above.)
     */
    if unlikely((*expr).expr_simple_lxid != curlxid) {
        oldcontext = MemoryContextSwitchTo((*(*estate).simple_eval_estate).es_query_cxt);
        (*expr).expr_simple_state =
            ExecInitExprWithParams((*expr).expr_simple_expr, (*econtext).ecxt_param_list_info);
        (*expr).expr_simple_in_use = false;
        (*expr).expr_simple_lxid = curlxid;
        MemoryContextSwitchTo(oldcontext);
    }

    /*
     * We have to do some of the things SPI_execute_plan would do, in
     * particular push a new snapshot so that stable functions within the
     * expression can see updates made so far by our own function.  However,
     * we can skip doing that (and just invoke the expression with the same
     * snapshot passed to our function) in some cases, which is useful because
     * it's quite expensive relative to the cost of a simple expression.  We
     * can skip it if the expression contains no stable or volatile functions;
     * immutable functions shouldn't need to see our updates.  Also, if this
     * is a read-only function, we haven't made any updates so again it's okay
     * to skip.
     */
    oldcontext = MemoryContextSwitchTo(get_eval_mcontext(estate));
    need_snapshot = (*expr).expr_simple_mutable && !(*estate).readonly_func;
    if need_snapshot {
        CommandCounterIncrement();
        PushActiveSnapshot(GetTransactionSnapshot());
    }

    /*
     * Mark expression as busy for the duration of the ExecEvalExpr call.
     */
    (*expr).expr_simple_in_use = true;

    /*
     * Finally we can call the executor to evaluate the expression
     */
    *result = ExecEvalExpr((*expr).expr_simple_state, econtext, isNull);

    /* Assorted cleanup */
    (*expr).expr_simple_in_use = false;

    (*econtext).ecxt_param_list_info = null_mut();

    (*paramLI).parserSetupArg = save_setup_arg;

    if need_snapshot {
        PopActiveSnapshot();
    }

    MemoryContextSwitchTo(oldcontext);

    /*
     * That's it.
     */
    true
}

/*
 * Create a ParamListInfo to pass to SPI
 *
 * We use a single ParamListInfo struct for all SPI calls made to evaluate
 * PLpgSQL_exprs in this estate.  It contains no per-param data, just hook
 * functions, so it's effectively read-only for SPI.
 *
 * An exception from pure read-only-ness is that the parserSetupArg points
 * to the specific PLpgSQL_expr being evaluated.  This is not an issue for
 * statement-level callers, but lower-level callers must save and restore
 * estate->paramLI->parserSetupArg just in case there's an active evaluation
 * at an outer call level.  (A plausible alternative design would be to
 * create a ParamListInfo struct for each PLpgSQL_expr, but for the moment
 * that seems like a waste of memory.)
 */
unsafe fn setup_param_list(
    estate: *mut PLpgSQL_execstate,
    expr: *mut PLpgSQL_expr,
) -> ParamListInfo {
    let paramLI: ParamListInfo;

    /*
     * We must have created the SPIPlan already (hence, query text has been
     * parsed/analyzed at least once); else we cannot rely on expr->paramnos.
     */
    Assert!(!(*expr).plan.is_null());

    /*
     * We only need a ParamListInfo if the expression has parameters.
     */
    if !bms_is_empty((*expr).paramnos) {
        /* Use the common ParamListInfo */
        paramLI = (*estate).paramLI;

        /*
         * Set up link to active expr where the hook functions can find it.
         * Callers must save and restore parserSetupArg if there is any chance
         * that they are interrupting an active use of parameters.
         */
        (*paramLI).parserSetupArg = expr as *mut c_void;
    } else {
        /*
         * Expression requires no parameters.  Be sure we represent this case
         * as a NULL ParamListInfo, so that plancache.c knows there is no
         * point in a custom plan.
         */
        paramLI = null_mut();
    }
    paramLI
}

/*
 * plpgsql_param_fetch		paramFetch callback for dynamic parameter fetch
 *
 * We always use the caller's workspace to construct the returned struct.
 *
 * Note: this is no longer used during query execution.  It is used during
 * planning (with speculative == true) and when the ParamListInfo we supply
 * to the executor is copied into a cursor portal or transferred to a
 * parallel child process.
 */
unsafe extern "C" fn plpgsql_param_fetch(
    params: ParamListInfo,
    paramid: c_int,
    speculative: bool,
    prm: *mut ParamExternData,
) -> *mut ParamExternData {
    let dno: c_int;
    let estate: *mut PLpgSQL_execstate;
    let expr: *mut PLpgSQL_expr;
    let datum: *mut PLpgSQL_datum;
    let mut ok: bool = true;
    let mut prmtypmod: int32 = 0; /* uninitialized in the C */

    /* paramid's are 1-based, but dnos are 0-based */
    dno = paramid.wrapping_sub(1);
    Assert!(dno >= 0 && dno < (*params).numParams);

    /* fetch back the hook data */
    estate = (*params).paramFetchArg as *mut PLpgSQL_execstate;
    expr = (*params).parserSetupArg as *mut PLpgSQL_expr;
    Assert!((*params).numParams == (*estate).ndatums);

    /* now we can access the target datum */
    datum = *(*estate).datums.add(dno as usize);

    /*
     * Since copyParamList() or SerializeParamList() will try to materialize
     * every single parameter slot, it's important to return a dummy param
     * when asked for a datum that's not supposed to be used by this SQL
     * expression.  Otherwise we risk failures in exec_eval_datum(), or
     * copying a lot more data than necessary.
     */
    if !bms_is_member(dno, (*expr).paramnos) {
        ok = false;
    }
    /*
     * If the access is speculative, we prefer to return no data rather than
     * to fail in exec_eval_datum().  Check the likely failure cases.
     */
    else if speculative {
        match (*datum).dtype {
            PLPGSQL_DTYPE_VAR | PLPGSQL_DTYPE_PROMISE => { /* always safe */ }

            PLPGSQL_DTYPE_ROW => { /* should be safe in all interesting cases */ }

            PLPGSQL_DTYPE_REC => { /* always safe (might return NULL, that's fine) */ }

            PLPGSQL_DTYPE_RECFIELD => {
                let recfield: *mut PLpgSQL_recfield = datum as *mut PLpgSQL_recfield;
                let rec: *mut PLpgSQL_rec;

                rec = *(*estate).datums.add((*recfield).recparentno as usize) as *mut PLpgSQL_rec;

                /*
                 * If record variable is NULL, don't risk anything.
                 */
                if (*rec).erh.is_null() {
                    ok = false;
                }
                /*
                 * Look up the field's properties if we have not already,
                 * or if the tuple descriptor ID changed since last time.
                 */
                else if unlikely((*recfield).rectupledescid != (*(*rec).erh).er_tupdesc_id) {
                    if expanded_record_lookup_field(
                        (*rec).erh,
                        (*recfield).fieldname,
                        &raw mut (*recfield).finfo,
                    ) {
                        (*recfield).rectupledescid = (*(*rec).erh).er_tupdesc_id;
                    } else {
                        ok = false;
                    }
                }
            }

            _ => {
                ok = false;
            }
        }
    }

    /* Return "no such parameter" if not ok */
    if !ok {
        (*prm).value = 0 as Datum;
        (*prm).isnull = true;
        (*prm).pflags = 0;
        (*prm).ptype = InvalidOid;
        return prm;
    }

    /* OK, evaluate the value and store into the return struct */
    exec_eval_datum(
        estate,
        datum,
        &raw mut (*prm).ptype,
        &raw mut prmtypmod,
        &raw mut (*prm).value,
        &raw mut (*prm).isnull,
    );
    /* We can always mark params as "const" for executor's purposes */
    (*prm).pflags = PARAM_FLAG_CONST as uint16;

    /*
     * If it's a read/write expanded datum, convert reference to read-only.
     * (There's little point in trying to optimize read/write parameters,
     * given the cases in which this function is used.)
     */
    if (*datum).dtype == PLPGSQL_DTYPE_VAR {
        (*prm).value = MakeExpandedObjectReadOnly(
            (*prm).value,
            (*prm).isnull,
            (*(*(datum as *mut PLpgSQL_var)).datatype).typlen,
        );
    } else if (*datum).dtype == PLPGSQL_DTYPE_REC {
        (*prm).value = MakeExpandedObjectReadOnly((*prm).value, (*prm).isnull, -1);
    }

    prm
}

/*
 * plpgsql_param_compile		paramCompile callback for plpgsql parameters
 */
unsafe extern "C" fn plpgsql_param_compile(
    params: ParamListInfo,
    param: *mut Param,
    state: *mut ExprState,
    resv: *mut Datum,
    resnull: *mut bool,
) {
    let estate: *mut PLpgSQL_execstate;
    let expr: *mut PLpgSQL_expr;
    let dno: c_int;
    let datum: *mut PLpgSQL_datum;
    let mut scratch: ExprEvalStep = zeroed(); /* uninitialized in the C */

    /* fetch back the hook data */
    estate = (*params).paramFetchArg as *mut PLpgSQL_execstate;
    expr = (*params).parserSetupArg as *mut PLpgSQL_expr;

    /* paramid's are 1-based, but dnos are 0-based */
    dno = (*param).paramid.wrapping_sub(1);
    Assert!(dno >= 0 && dno < (*estate).ndatums);

    /* now we can access the target datum */
    datum = *(*estate).datums.add(dno as usize);

    scratch.opcode = EEOP_PARAM_CALLBACK as isize;
    scratch.resvalue = resv;
    scratch.resnull = resnull;

    /*
     * Select appropriate eval function.
     *
     * First, if this Param references the same varlena-type DTYPE_VAR datum
     * that is the target of the assignment containing this simple expression,
     * then it's possible we will be able to optimize handling of R/W expanded
     * datums.  We don't want to do the work needed to determine that unless
     * we actually see a R/W expanded datum at runtime, so install a checking
     * function that will figure that out when needed.
     *
     * Otherwise, it seems worth special-casing DTYPE_VAR and DTYPE_RECFIELD
     * for performance.  Also, we can determine in advance whether
     * MakeExpandedObjectReadOnly() will be required.  Currently, only
     * VAR/PROMISE and REC datums could contain read/write expanded objects.
     */
    if (*datum).dtype == PLPGSQL_DTYPE_VAR {
        let isvarlena: bool = (*(*(datum as *mut PLpgSQL_var)).datatype).typlen as c_int == -1;

        if isvarlena && dno == (*expr).target_param && !(*expr).expr_simple_expr.is_null() {
            scratch.d.cparam.paramfunc = Some(plpgsql_param_eval_var_check);
        } else if isvarlena {
            scratch.d.cparam.paramfunc = Some(plpgsql_param_eval_var_ro);
        } else {
            scratch.d.cparam.paramfunc = Some(plpgsql_param_eval_var);
        }
    } else if (*datum).dtype == PLPGSQL_DTYPE_RECFIELD {
        scratch.d.cparam.paramfunc = Some(plpgsql_param_eval_recfield);
    } else if (*datum).dtype == PLPGSQL_DTYPE_PROMISE {
        if (*(*(datum as *mut PLpgSQL_var)).datatype).typlen as c_int == -1 {
            scratch.d.cparam.paramfunc = Some(plpgsql_param_eval_generic_ro);
        } else {
            scratch.d.cparam.paramfunc = Some(plpgsql_param_eval_generic);
        }
    } else if (*datum).dtype == PLPGSQL_DTYPE_REC {
        scratch.d.cparam.paramfunc = Some(plpgsql_param_eval_generic_ro);
    } else {
        scratch.d.cparam.paramfunc = Some(plpgsql_param_eval_generic);
    }

    /*
     * Note: it's tempting to use paramarg to store the estate pointer and
     * thereby save an indirection or two in the eval functions.  But that
     * doesn't work because the compiled expression might be used with
     * different estates for the same PL/pgSQL function.  Instead, store
     * pointers to the PLpgSQL_expr as well as this specific Param, to support
     * plpgsql_param_eval_var_check().
     */
    scratch.d.cparam.paramarg = expr as *mut c_void;
    scratch.d.cparam.paramarg2 = param as *mut c_void;
    scratch.d.cparam.paramid = (*param).paramid;
    scratch.d.cparam.paramtype = (*param).paramtype;
    ExprEvalPushStep(state, &raw const scratch);
}

/*
 * plpgsql_param_eval_var_check		evaluation of EEOP_PARAM_CALLBACK step
 *
 * This is specialized to the case of DTYPE_VAR variables for which
 * we may need to determine the applicability of a read/write optimization,
 * but we've not done that yet.  The work to determine applicability will
 * be done at most once (per construction of the PL/pgSQL function's cache
 * entry) when we first see that the target variable's old value is a R/W
 * expanded object.  If we never do see that, nothing is lost: the amount
 * of work done by this function in that case is just about the same as
 * what would be done by plpgsql_param_eval_var_ro, which is what we'd
 * have used otherwise.
 */
unsafe extern "C" fn plpgsql_param_eval_var_check(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    let params: ParamListInfo;
    let estate: *mut PLpgSQL_execstate;
    let dno: c_int = (*op).d.cparam.paramid.wrapping_sub(1);
    let var: *mut PLpgSQL_var;

    /* fetch back the hook data */
    params = (*econtext).ecxt_param_list_info;
    estate = (*params).paramFetchArg as *mut PLpgSQL_execstate;
    Assert!(dno >= 0 && dno < (*estate).ndatums);

    /* now we can access the target datum */
    var = *(*estate).datums.add(dno as usize) as *mut PLpgSQL_var;
    Assert!((*var).dtype == PLPGSQL_DTYPE_VAR);

    /*
     * If the variable's current value is a R/W expanded object, it's time to
     * decide whether/how to optimize the assignment.
     */
    if !(*var).isnull && VARATT_IS_EXTERNAL_EXPANDED_RW(DatumGetPointer((*var).value)) {
        let expr: *mut PLpgSQL_expr = (*op).d.cparam.paramarg as *mut PLpgSQL_expr;
        let param: *mut Param = (*op).d.cparam.paramarg2 as *mut Param;

        /*
         * We might have already figured this out while evaluating some other
         * Param referencing the same variable, so check expr_rwopt first.
         */
        if (*expr).expr_rwopt == PLPGSQL_RWOPT_UNKNOWN {
            exec_check_rw_parameter(expr, (*op).d.cparam.paramid);
        }

        /*
         * Update the callback pointer to match what we decided to do, so that
         * this function will not be called again.  Then pass off this
         * execution to the newly-selected function.
         */
        match (*expr).expr_rwopt {
            PLPGSQL_RWOPT_UNKNOWN => {
                Assert!(false);
            }
            PLPGSQL_RWOPT_NOPE => {
                /* Force the value to read-only in all future executions */
                (*op).d.cparam.paramfunc = Some(plpgsql_param_eval_var_ro);
                plpgsql_param_eval_var_ro(state, op, econtext);
            }
            PLPGSQL_RWOPT_TRANSFER => {
                /* There can be only one matching Param in this case */
                Assert!(param == (*expr).expr_rw_param);
                /* When the value is read/write, transfer to exec context */
                (*op).d.cparam.paramfunc = Some(plpgsql_param_eval_var_transfer);
                plpgsql_param_eval_var_transfer(state, op, econtext);
            }
            PLPGSQL_RWOPT_INPLACE => {
                if param == (*expr).expr_rw_param {
                    /* When the value is read/write, deliver it as-is */
                    (*op).d.cparam.paramfunc = Some(plpgsql_param_eval_var);
                    plpgsql_param_eval_var(state, op, econtext);
                } else {
                    /* Not the optimizable reference, so force to read-only */
                    (*op).d.cparam.paramfunc = Some(plpgsql_param_eval_var_ro);
                    plpgsql_param_eval_var_ro(state, op, econtext);
                }
            }
            _ => { /* (Port: the C's switch has no default; nothing is done.) */ }
        }
        return;
    }

    /*
     * Otherwise, continue to postpone that decision, and execute an inlined
     * version of exec_eval_datum().  Although this value could potentially
     * need MakeExpandedObjectReadOnly, we know it doesn't right now.
     */
    *(*op).resvalue = (*var).value;
    *(*op).resnull = (*var).isnull;

    /* safety check -- an assertion should be sufficient */
    Assert!((*(*var).datatype).typoid == (*op).d.cparam.paramtype);
}

/*
 * plpgsql_param_eval_var_transfer		evaluation of EEOP_PARAM_CALLBACK step
 *
 * This is specialized to the case of DTYPE_VAR variables for which
 * we have determined that a read/write expanded value can be handed off
 * into execution of the expression (and then possibly returned to our
 * function's ownership afterwards).  We have to test though, because the
 * variable might not contain a read/write expanded value during this
 * execution.
 */
#[allow(unused_variables)] /* state, as in the C */
unsafe extern "C" fn plpgsql_param_eval_var_transfer(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    let params: ParamListInfo;
    let estate: *mut PLpgSQL_execstate;
    let dno: c_int = (*op).d.cparam.paramid.wrapping_sub(1);
    let var: *mut PLpgSQL_var;

    /* fetch back the hook data */
    params = (*econtext).ecxt_param_list_info;
    estate = (*params).paramFetchArg as *mut PLpgSQL_execstate;
    Assert!(dno >= 0 && dno < (*estate).ndatums);

    /* now we can access the target datum */
    var = *(*estate).datums.add(dno as usize) as *mut PLpgSQL_var;
    Assert!((*var).dtype == PLPGSQL_DTYPE_VAR);

    /*
     * If the variable's current value is a R/W expanded object, transfer its
     * ownership into the expression execution context, then drop our own
     * reference to the value by setting the variable to NULL.  That'll be
     * overwritten (perhaps with this same object) when control comes back
     * from the expression.
     */
    if !(*var).isnull && VARATT_IS_EXTERNAL_EXPANDED_RW(DatumGetPointer((*var).value)) {
        *(*op).resvalue = TransferExpandedObject((*var).value, get_eval_mcontext(estate));
        *(*op).resnull = false;

        (*var).value = 0 as Datum;
        (*var).isnull = true;
        (*var).freeval = false;
    } else {
        /*
         * Otherwise we can pass the variable's value directly; we now know
         * that MakeExpandedObjectReadOnly isn't needed.
         */
        *(*op).resvalue = (*var).value;
        *(*op).resnull = (*var).isnull;
    }

    /* safety check -- an assertion should be sufficient */
    Assert!((*(*var).datatype).typoid == (*op).d.cparam.paramtype);
}

/*
 * plpgsql_param_eval_var		evaluation of EEOP_PARAM_CALLBACK step
 *
 * This is specialized to the case of DTYPE_VAR variables for which
 * we do not need to invoke MakeExpandedObjectReadOnly.
 */
#[allow(unused_variables)] /* state, as in the C */
unsafe extern "C" fn plpgsql_param_eval_var(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    let params: ParamListInfo;
    let estate: *mut PLpgSQL_execstate;
    let dno: c_int = (*op).d.cparam.paramid.wrapping_sub(1);
    let var: *mut PLpgSQL_var;

    /* fetch back the hook data */
    params = (*econtext).ecxt_param_list_info;
    estate = (*params).paramFetchArg as *mut PLpgSQL_execstate;
    Assert!(dno >= 0 && dno < (*estate).ndatums);

    /* now we can access the target datum */
    var = *(*estate).datums.add(dno as usize) as *mut PLpgSQL_var;
    Assert!((*var).dtype == PLPGSQL_DTYPE_VAR);

    /* inlined version of exec_eval_datum() */
    *(*op).resvalue = (*var).value;
    *(*op).resnull = (*var).isnull;

    /* safety check -- an assertion should be sufficient */
    Assert!((*(*var).datatype).typoid == (*op).d.cparam.paramtype);
}

/*
 * plpgsql_param_eval_var_ro		evaluation of EEOP_PARAM_CALLBACK step
 *
 * This is specialized to the case of DTYPE_VAR variables for which
 * we need to invoke MakeExpandedObjectReadOnly.
 */
#[allow(unused_variables)] /* state, as in the C */
unsafe extern "C" fn plpgsql_param_eval_var_ro(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    let params: ParamListInfo;
    let estate: *mut PLpgSQL_execstate;
    let dno: c_int = (*op).d.cparam.paramid.wrapping_sub(1);
    let var: *mut PLpgSQL_var;

    /* fetch back the hook data */
    params = (*econtext).ecxt_param_list_info;
    estate = (*params).paramFetchArg as *mut PLpgSQL_execstate;
    Assert!(dno >= 0 && dno < (*estate).ndatums);

    /* now we can access the target datum */
    var = *(*estate).datums.add(dno as usize) as *mut PLpgSQL_var;
    Assert!((*var).dtype == PLPGSQL_DTYPE_VAR);

    /*
     * Inlined version of exec_eval_datum() ... and while we're at it, force
     * expanded datums to read-only.
     */
    *(*op).resvalue = MakeExpandedObjectReadOnly((*var).value, (*var).isnull, -1);
    *(*op).resnull = (*var).isnull;

    /* safety check -- an assertion should be sufficient */
    Assert!((*(*var).datatype).typoid == (*op).d.cparam.paramtype);
}

/*
 * plpgsql_param_eval_recfield		evaluation of EEOP_PARAM_CALLBACK step
 *
 * This is specialized to the case of DTYPE_RECFIELD variables, for which
 * we never need to invoke MakeExpandedObjectReadOnly.
 */
#[allow(unused_variables)] /* state, as in the C */
unsafe extern "C" fn plpgsql_param_eval_recfield(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    pg_func!(plpgsql_param_eval_recfield);
    let params: ParamListInfo;
    let estate: *mut PLpgSQL_execstate;
    let dno: c_int = (*op).d.cparam.paramid.wrapping_sub(1);
    let recfield: *mut PLpgSQL_recfield;
    let rec: *mut PLpgSQL_rec;
    let mut erh: *mut ExpandedRecordHeader;

    /* fetch back the hook data */
    params = (*econtext).ecxt_param_list_info;
    estate = (*params).paramFetchArg as *mut PLpgSQL_execstate;
    Assert!(dno >= 0 && dno < (*estate).ndatums);

    /* now we can access the target datum */
    recfield = *(*estate).datums.add(dno as usize) as *mut PLpgSQL_recfield;
    Assert!((*recfield).dtype == PLPGSQL_DTYPE_RECFIELD);

    /* inline the relevant part of exec_eval_datum */
    rec = *(*estate).datums.add((*recfield).recparentno as usize) as *mut PLpgSQL_rec;
    erh = (*rec).erh;

    /*
     * If record variable is NULL, instantiate it if it has a named composite
     * type, else complain.  (This won't change the logical state of the
     * record: it's still NULL.)
     */
    if erh.is_null() {
        instantiate_empty_record_variable(estate, rec);
        erh = (*rec).erh;
    }

    /*
     * Look up the field's properties if we have not already, or if the tuple
     * descriptor ID changed since last time.
     */
    if unlikely((*recfield).rectupledescid != (*erh).er_tupdesc_id) {
        if !expanded_record_lookup_field(erh, (*recfield).fieldname, &raw mut (*recfield).finfo) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "record \"%s\" has no field \"%s\"",
                    (*rec).refname,
                    (*recfield).fieldname
                )
            );
        }
        (*recfield).rectupledescid = (*erh).er_tupdesc_id;
    }

    /* OK to fetch the field value. */
    *(*op).resvalue = expanded_record_get_field(erh, (*recfield).finfo.fnumber, (*op).resnull);

    /* safety check -- needed for, eg, record fields */
    if unlikely((*recfield).finfo.ftypeid != (*op).d.cparam.paramtype) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "type of parameter %d (%s) does not match that when preparing the plan (%s)",
                (*op).d.cparam.paramid,
                format_type_be((*recfield).finfo.ftypeid),
                format_type_be((*op).d.cparam.paramtype)
            )
        );
    }
}

/*
 * plpgsql_param_eval_generic		evaluation of EEOP_PARAM_CALLBACK step
 *
 * This handles all variable types, but assumes we do not need to invoke
 * MakeExpandedObjectReadOnly.
 */
#[allow(unused_variables)] /* state, as in the C */
unsafe extern "C" fn plpgsql_param_eval_generic(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    pg_func!(plpgsql_param_eval_generic);
    let params: ParamListInfo;
    let estate: *mut PLpgSQL_execstate;
    let dno: c_int = (*op).d.cparam.paramid.wrapping_sub(1);
    let datum: *mut PLpgSQL_datum;
    let mut datumtype: Oid = InvalidOid; /* uninitialized in the C */
    let mut datumtypmod: int32 = 0; /* uninitialized in the C */

    /* fetch back the hook data */
    params = (*econtext).ecxt_param_list_info;
    estate = (*params).paramFetchArg as *mut PLpgSQL_execstate;
    Assert!(dno >= 0 && dno < (*estate).ndatums);

    /* now we can access the target datum */
    datum = *(*estate).datums.add(dno as usize);

    /* fetch datum's value */
    exec_eval_datum(
        estate,
        datum,
        &raw mut datumtype,
        &raw mut datumtypmod,
        (*op).resvalue,
        (*op).resnull,
    );

    /* safety check -- needed for, eg, record fields */
    if unlikely(datumtype != (*op).d.cparam.paramtype) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "type of parameter %d (%s) does not match that when preparing the plan (%s)",
                (*op).d.cparam.paramid,
                format_type_be(datumtype),
                format_type_be((*op).d.cparam.paramtype)
            )
        );
    }
}

/*
 * plpgsql_param_eval_generic_ro	evaluation of EEOP_PARAM_CALLBACK step
 *
 * This handles all variable types, but assumes we need to invoke
 * MakeExpandedObjectReadOnly (hence, variable must be of a varlena type).
 */
#[allow(unused_variables)] /* state, as in the C */
unsafe extern "C" fn plpgsql_param_eval_generic_ro(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    pg_func!(plpgsql_param_eval_generic_ro);
    let params: ParamListInfo;
    let estate: *mut PLpgSQL_execstate;
    let dno: c_int = (*op).d.cparam.paramid.wrapping_sub(1);
    let datum: *mut PLpgSQL_datum;
    let mut datumtype: Oid = InvalidOid; /* uninitialized in the C */
    let mut datumtypmod: int32 = 0; /* uninitialized in the C */

    /* fetch back the hook data */
    params = (*econtext).ecxt_param_list_info;
    estate = (*params).paramFetchArg as *mut PLpgSQL_execstate;
    Assert!(dno >= 0 && dno < (*estate).ndatums);

    /* now we can access the target datum */
    datum = *(*estate).datums.add(dno as usize);

    /* fetch datum's value */
    exec_eval_datum(
        estate,
        datum,
        &raw mut datumtype,
        &raw mut datumtypmod,
        (*op).resvalue,
        (*op).resnull,
    );

    /* safety check -- needed for, eg, record fields */
    if unlikely(datumtype != (*op).d.cparam.paramtype) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "type of parameter %d (%s) does not match that when preparing the plan (%s)",
                (*op).d.cparam.paramid,
                format_type_be(datumtype),
                format_type_be((*op).d.cparam.paramtype)
            )
        );
    }

    /* force the value to read-only */
    *(*op).resvalue = MakeExpandedObjectReadOnly(*(*op).resvalue, *(*op).resnull, -1);
}

/*
 * exec_move_row			Move one tuple's values into a record or row
 *
 * tup and tupdesc may both be NULL if we're just assigning an indeterminate
 * composite NULL to the target.  Alternatively, can have tup be NULL and
 * tupdesc not NULL, in which case we assign a row of NULLs to the target.
 *
 * Since this uses the mcontext for workspace, caller should eventually call
 * exec_eval_cleanup to prevent long-term memory leaks.
 */
unsafe fn exec_move_row(
    estate: *mut PLpgSQL_execstate,
    target: *mut PLpgSQL_variable,
    tup: HeapTuple,
    tupdesc: TupleDesc,
) {
    let mut newerh: *mut ExpandedRecordHeader = null_mut();

    /*
     * If target is RECORD, we may be able to avoid field-by-field processing.
     */
    if (*target).dtype == PLPGSQL_DTYPE_REC {
        let rec: *mut PLpgSQL_rec = target as *mut PLpgSQL_rec;

        /*
         * If we have no source tupdesc, just set the record variable to NULL.
         * (If we have a source tupdesc but not a tuple, we'll set the
         * variable to a row of nulls, instead.  This is odd perhaps, but
         * backwards compatible.)
         */
        if tupdesc.is_null() {
            if !(*rec).datatype.is_null() && (*(*rec).datatype).typtype == TYPTYPE_DOMAIN as c_char
            {
                /*
                 * If it's a composite domain, NULL might not be a legal
                 * value, so we instead need to make an empty expanded record
                 * and ensure that domain type checking gets done.  If there
                 * is already an expanded record, piggyback on its lookups.
                 */
                newerh = make_expanded_record_for_rec(estate, rec, null_mut(), (*rec).erh);
                expanded_record_set_tuple(newerh, null_mut(), false, false);
                assign_record_var(estate, rec, newerh);
            } else {
                /* Just clear it to NULL */
                if !(*rec).erh.is_null() {
                    DeleteExpandedObject(ExpandedRecordGetDatum((*rec).erh));
                }
                (*rec).erh = null_mut();
            }
            return;
        }

        /*
         * Build a new expanded record with appropriate tupdesc.
         */
        newerh = make_expanded_record_for_rec(estate, rec, tupdesc, null_mut());

        /*
         * If the rowtypes match, or if we have no tuple anyway, we can
         * complete the assignment without field-by-field processing.
         *
         * The tests here are ordered more or less in order of cheapness.  We
         * can easily detect it will work if the target is declared RECORD or
         * has the same typeid as the source.  But when assigning from a query
         * result, it's common to have a source tupdesc that's labeled RECORD
         * but is actually physically compatible with a named-composite-type
         * target, so it's worth spending extra cycles to check for that.
         */
        if (*rec).rectypeid == RECORDOID as Oid
            || (*rec).rectypeid == (*tupdesc).tdtypeid
            || !HeapTupleIsValid(tup)
            || compatible_tupdescs(tupdesc, expanded_record_get_tupdesc(newerh))
        {
            if !HeapTupleIsValid(tup) {
                /* No data, so force the record into all-nulls state */
                deconstruct_expanded_record(newerh);
            } else {
                /* No coercion is needed, so just assign the row value */
                expanded_record_set_tuple(newerh, tup, true, !(*estate).atomic);
            }

            /* Complete the assignment */
            assign_record_var(estate, rec, newerh);

            return;
        }
    }

    /*
     * Otherwise, deconstruct the tuple and do field-by-field assignment,
     * using exec_move_row_from_fields.
     */
    if !tupdesc.is_null() && HeapTupleIsValid(tup) {
        let td_natts: c_int = (*tupdesc).natts;
        let values: *mut Datum;
        let nulls: *mut bool;
        let mut values_local: MaybeUninit<[Datum; 64]> = MaybeUninit::uninit();
        let mut nulls_local: MaybeUninit<[bool; 64]> = MaybeUninit::uninit();

        /*
         * Need workspace arrays.  If td_natts is small enough, use local
         * arrays to save doing a palloc.  Even if it's not small, we can
         * allocate both the Datum and isnull arrays in one palloc chunk.
         */
        /* (Port: lengthof(values_local) is a size_t, so the C compares in size_t.) */
        if td_natts as usize <= 64 {
            values = values_local.as_mut_ptr() as *mut Datum;
            nulls = nulls_local.as_mut_ptr() as *mut bool;
        } else {
            let chunk: *mut c_char;

            chunk = eval_mcontext_alloc(
                estate,
                (td_natts as Size).wrapping_mul(size_of::<Datum>() + size_of::<bool>()),
            ) as *mut c_char;
            values = chunk as *mut Datum;
            nulls = chunk.wrapping_add((td_natts as usize).wrapping_mul(size_of::<Datum>()))
                as *mut bool;
        }

        heap_deform_tuple(tup, tupdesc, values, nulls);

        exec_move_row_from_fields(estate, target, newerh, values, nulls, tupdesc);
    } else {
        /*
         * Assign all-nulls.
         */
        exec_move_row_from_fields(estate, target, newerh, null_mut(), null_mut(), null_mut());
    }
}

/*
 * Verify that a PLpgSQL_rec's rectypeid is up-to-date.
 */
unsafe fn revalidate_rectypeid(rec: *mut PLpgSQL_rec) {
    pg_func!(revalidate_rectypeid);
    let typ: *mut PLpgSQL_type = (*rec).datatype;
    let mut typentry: *mut TypeCacheEntry;

    if (*rec).rectypeid == RECORDOID as Oid {
        return; /* it's RECORD, so nothing to do */
    }
    Assert!(!typ.is_null());
    if !(*typ).tcache.is_null() && (*(*typ).tcache).tupDesc_identifier == (*typ).tupdesc_id {
        /*
         * Although *typ is known up-to-date, it's possible that rectypeid
         * isn't, because *rec is cloned during each function startup from a
         * copy that we don't have a good way to update.  Hence, forcibly fix
         * rectypeid before returning.
         */
        (*rec).rectypeid = (*typ).typoid;
        return;
    }

    /*
     * typcache entry has suffered invalidation, so re-look-up the type name
     * if possible, and then recheck the type OID.  If we don't have a
     * TypeName, then we just have to soldier on with the OID we've got.
     */
    if !(*typ).origtypname.is_null() {
        /* this bit should match parse_datatype() in pl_gram.y */
        typenameTypeIdAndMod(
            null_mut(),
            (*typ).origtypname,
            &raw mut (*typ).typoid,
            &raw mut (*typ).atttypmod,
        );
    }

    /* this bit should match build_datatype() in pl_comp.c */
    typentry = lookup_type_cache(
        (*typ).typoid,
        (TYPECACHE_TUPDESC | TYPECACHE_DOMAIN_BASE_INFO) as c_int,
    );
    if (*typentry).typtype == TYPTYPE_DOMAIN as c_char {
        typentry = lookup_type_cache((*typentry).domainBaseType, TYPECACHE_TUPDESC as c_int);
    }
    if (*typentry).tupDesc.is_null() {
        /*
         * If we get here, user tried to replace a composite type with a
         * non-composite one.  We're not gonna support that.
         */
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("type %s is not composite", format_type_be((*typ).typoid))
        );
    }

    /*
     * Update tcache and tupdesc_id.  Since we don't support changing to a
     * non-composite type, none of the rest of *typ needs to change.
     */
    (*typ).tcache = typentry;
    (*typ).tupdesc_id = (*typentry).tupDesc_identifier;

    /*
     * Update *rec, too.  (We'll deal with subsidiary RECFIELDs as needed.)
     */
    (*rec).rectypeid = (*typ).typoid;
}

/*
 * Build an expanded record object suitable for assignment to "rec".
 *
 * Caller must supply either a source tuple descriptor or a source expanded
 * record (not both).  If the record variable has declared type RECORD,
 * it'll adopt the source's rowtype.  Even if it doesn't, we may be able to
 * piggyback on a source expanded record to save a typcache lookup.
 *
 * Caller must fill the object with data, then do assign_record_var().
 *
 * The new record is initially put into the mcontext, so it will be cleaned up
 * if we fail before reaching assign_record_var().
 */
unsafe fn make_expanded_record_for_rec(
    estate: *mut PLpgSQL_execstate,
    rec: *mut PLpgSQL_rec,
    mut srctupdesc: TupleDesc,
    srcerh: *mut ExpandedRecordHeader,
) -> *mut ExpandedRecordHeader {
    let newerh: *mut ExpandedRecordHeader;
    let mcontext: MemoryContext = get_eval_mcontext(estate);

    if (*rec).rectypeid != RECORDOID as Oid {
        /*
         * Make sure rec->rectypeid is up-to-date before using it.
         */
        revalidate_rectypeid(rec);

        /*
         * New record must be of desired type, but maybe srcerh has already
         * done all the same lookups.
         */
        if !srcerh.is_null() && (*rec).rectypeid == (*srcerh).er_decltypeid {
            newerh = make_expanded_record_from_exprecord(srcerh, mcontext);
        } else {
            newerh = make_expanded_record_from_typeid((*rec).rectypeid, -1, mcontext);
        }
    } else {
        /*
         * We'll adopt the input tupdesc.  We can still use
         * make_expanded_record_from_exprecord, if srcerh isn't a composite
         * domain.  (If it is, we effectively adopt its base type.)
         */
        if !srcerh.is_null() && !ExpandedRecordIsDomain(srcerh) {
            newerh = make_expanded_record_from_exprecord(srcerh, mcontext);
        } else {
            if srctupdesc.is_null() {
                srctupdesc = expanded_record_get_tupdesc(srcerh);
            }
            newerh = make_expanded_record_from_tupdesc(srctupdesc, mcontext);
        }
    }

    newerh
}

/*
 * exec_move_row_from_fields	Move arrays of field values into a record or row
 *
 * When assigning to a record, the caller must have already created a suitable
 * new expanded record object, newerh.  Pass NULL when assigning to a row.
 *
 * tupdesc describes the input row, which might have different column
 * types and/or different dropped-column positions than the target.
 * values/nulls/tupdesc can all be NULL if we just want to assign nulls to
 * all fields of the record or row.
 *
 * Since this uses the mcontext for workspace, caller should eventually call
 * exec_eval_cleanup to prevent long-term memory leaks.
 */
unsafe fn exec_move_row_from_fields(
    estate: *mut PLpgSQL_execstate,
    target: *mut PLpgSQL_variable,
    newerh: *mut ExpandedRecordHeader,
    mut values: *mut Datum,
    mut nulls: *mut bool,
    tupdesc: TupleDesc,
) {
    pg_func!(exec_move_row_from_fields);
    let td_natts: c_int = if !tupdesc.is_null() {
        (*tupdesc).natts
    } else {
        0
    };
    let mut fnum: c_int;
    let mut anum: c_int;
    let mut strict_multiassignment_level: c_int = 0;

    /*
     * The extra check strict strict_multi_assignment can be active, only when
     * input tupdesc is specified.
     */
    if !tupdesc.is_null() {
        if (plpgsql_extra_errors & PLPGSQL_XCHECK_STRICTMULTIASSIGNMENT) != 0 {
            strict_multiassignment_level = ERROR;
        } else if (plpgsql_extra_warnings & PLPGSQL_XCHECK_STRICTMULTIASSIGNMENT) != 0 {
            strict_multiassignment_level = WARNING;
        }
    }

    /* Handle RECORD-target case */
    if (*target).dtype == PLPGSQL_DTYPE_REC {
        let rec: *mut PLpgSQL_rec = target as *mut PLpgSQL_rec;
        let var_tupdesc: TupleDesc;
        let mut newvalues_local: MaybeUninit<[Datum; 64]> = MaybeUninit::uninit();
        let mut newnulls_local: MaybeUninit<[bool; 64]> = MaybeUninit::uninit();

        Assert!(!newerh.is_null()); /* caller must have built new object */

        var_tupdesc = expanded_record_get_tupdesc(newerh);

        /*
         * Coerce field values if needed.  This might involve dealing with
         * different sets of dropped columns and/or coercing individual column
         * types.  That's sort of a pain, but historically plpgsql has allowed
         * it, so we preserve the behavior.  However, it's worth a quick check
         * to see if the tupdescs are identical.  (Since expandedrecord.c
         * prefers to use refcounted tupdescs from the typcache, expanded
         * records with the same rowtype will have pointer-equal tupdescs.)
         */
        if var_tupdesc != tupdesc {
            let vtd_natts: c_int = (*var_tupdesc).natts;
            let newvalues: *mut Datum;
            let newnulls: *mut bool;

            /*
             * Need workspace arrays.  If vtd_natts is small enough, use local
             * arrays to save doing a palloc.  Even if it's not small, we can
             * allocate both the Datum and isnull arrays in one palloc chunk.
             */
            /* (Port: lengthof(newvalues_local) is a size_t, so the C compares in size_t.) */
            if vtd_natts as usize <= 64 {
                newvalues = newvalues_local.as_mut_ptr() as *mut Datum;
                newnulls = newnulls_local.as_mut_ptr() as *mut bool;
            } else {
                let chunk: *mut c_char;

                chunk = eval_mcontext_alloc(
                    estate,
                    (vtd_natts as Size).wrapping_mul(size_of::<Datum>() + size_of::<bool>()),
                ) as *mut c_char;
                newvalues = chunk as *mut Datum;
                newnulls = chunk.wrapping_add((vtd_natts as usize).wrapping_mul(size_of::<Datum>()))
                    as *mut bool;
            }

            /* Walk over destination columns */
            anum = 0;
            fnum = 0;
            while fnum < vtd_natts {
                let attr: Form_pg_attribute = TupleDescAttr(var_tupdesc, fnum);
                let value: Datum;
                let mut isnull: bool;
                let valtype: Oid;
                let valtypmod: int32;

                if (*attr).attisdropped {
                    /* expanded_record_set_fields should ignore this column */
                    fnum += 1;
                    continue; /* skip dropped column in record */
                }

                while anum < td_natts && (*TupleDescAttr(tupdesc, anum)).attisdropped {
                    anum += 1; /* skip dropped column in tuple */
                }

                if anum < td_natts {
                    value = *values.add(anum as usize);
                    isnull = *nulls.add(anum as usize);
                    valtype = (*TupleDescAttr(tupdesc, anum)).atttypid;
                    valtypmod = (*TupleDescAttr(tupdesc, anum)).atttypmod;
                    anum += 1;
                } else {
                    /* no source for destination column */
                    value = 0 as Datum;
                    isnull = true;
                    valtype = UNKNOWNOID as Oid;
                    valtypmod = -1;

                    /* When source value is missing */
                    if strict_multiassignment_level != 0 {
                        ereport!(
                            strict_multiassignment_level,
                            errcode(ERRCODE_DATATYPE_MISMATCH),
                            errmsg!(
                                "number of source and target fields in assignment does not match"
                            ),
                            /* translator: %s represents a name of an extra check */
                            errdetail!(
                                "%s check of %s is active.",
                                c"strict_multi_assignment".as_ptr(),
                                if strict_multiassignment_level == ERROR {
                                    c"extra_errors".as_ptr()
                                } else {
                                    c"extra_warnings".as_ptr()
                                }
                            ),
                            errhint!("Make sure the query returns the exact list of columns.")
                        );
                    }
                }

                /* Cast the new value to the right type, if needed. */
                *newvalues.add(fnum as usize) = exec_cast_value(
                    estate,
                    value,
                    &raw mut isnull,
                    valtype,
                    valtypmod,
                    (*attr).atttypid,
                    (*attr).atttypmod,
                );
                *newnulls.add(fnum as usize) = isnull;
                fnum += 1;
            }

            /*
             * When strict_multiassignment extra check is active, then ensure
             * there are no unassigned source attributes.
             */
            if strict_multiassignment_level != 0 && anum < td_natts {
                /* skip dropped columns in the source descriptor */
                while anum < td_natts && (*TupleDescAttr(tupdesc, anum)).attisdropped {
                    anum += 1;
                }

                if anum < td_natts {
                    ereport!(
                        strict_multiassignment_level,
                        errcode(ERRCODE_DATATYPE_MISMATCH),
                        errmsg!("number of source and target fields in assignment does not match"),
                        /* translator: %s represents a name of an extra check */
                        errdetail!(
                            "%s check of %s is active.",
                            c"strict_multi_assignment".as_ptr(),
                            if strict_multiassignment_level == ERROR {
                                c"extra_errors".as_ptr()
                            } else {
                                c"extra_warnings".as_ptr()
                            }
                        ),
                        errhint!("Make sure the query returns the exact list of columns.")
                    );
                }
            }

            values = newvalues;
            nulls = newnulls;
        }

        /* Insert the coerced field values into the new expanded record */
        expanded_record_set_fields(newerh, values, nulls, !(*estate).atomic);

        /* Complete the assignment */
        assign_record_var(estate, rec, newerh);

        return;
    }

    /* newerh should not have been passed in non-RECORD cases */
    Assert!(newerh.is_null());

    /*
     * For a row, we assign the individual field values to the variables the
     * row points to.
     *
     * NOTE: both this code and the record code above silently ignore extra
     * columns in the source and assume NULL for missing columns.  This is
     * pretty dubious but it's the historical behavior.
     *
     * If we have no input data at all, we'll assign NULL to all columns of
     * the row variable.
     */
    if (*target).dtype == PLPGSQL_DTYPE_ROW {
        let row: *mut PLpgSQL_row = target as *mut PLpgSQL_row;

        anum = 0;
        fnum = 0;
        while fnum < (*row).nfields {
            let var: *mut PLpgSQL_var;
            let value: Datum;
            let isnull: bool;
            let valtype: Oid;
            let valtypmod: int32;

            var = *(*estate)
                .datums
                .add(*(*row).varnos.add(fnum as usize) as usize)
                as *mut PLpgSQL_var;

            while anum < td_natts && (*TupleDescAttr(tupdesc, anum)).attisdropped {
                anum += 1; /* skip dropped column in tuple */
            }

            if anum < td_natts {
                value = *values.add(anum as usize);
                isnull = *nulls.add(anum as usize);
                valtype = (*TupleDescAttr(tupdesc, anum)).atttypid;
                valtypmod = (*TupleDescAttr(tupdesc, anum)).atttypmod;
                anum += 1;
            } else {
                /* no source for destination column */
                value = 0 as Datum;
                isnull = true;
                valtype = UNKNOWNOID as Oid;
                valtypmod = -1;

                if strict_multiassignment_level != 0 {
                    ereport!(
                        strict_multiassignment_level,
                        errcode(ERRCODE_DATATYPE_MISMATCH),
                        errmsg!("number of source and target fields in assignment does not match"),
                        /* translator: %s represents a name of an extra check */
                        errdetail!(
                            "%s check of %s is active.",
                            c"strict_multi_assignment".as_ptr(),
                            if strict_multiassignment_level == ERROR {
                                c"extra_errors".as_ptr()
                            } else {
                                c"extra_warnings".as_ptr()
                            }
                        ),
                        errhint!("Make sure the query returns the exact list of columns.")
                    );
                }
            }

            exec_assign_value(
                estate,
                var as *mut PLpgSQL_datum,
                value,
                isnull,
                valtype,
                valtypmod,
            );
            fnum += 1;
        }

        /*
         * When strict_multiassignment extra check is active, ensure there are
         * no unassigned source attributes.
         */
        if strict_multiassignment_level != 0 && anum < td_natts {
            while anum < td_natts && (*TupleDescAttr(tupdesc, anum)).attisdropped {
                anum += 1; /* skip dropped column in tuple */
            }

            if anum < td_natts {
                ereport!(
                    strict_multiassignment_level,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!("number of source and target fields in assignment does not match"),
                    /* translator: %s represents a name of an extra check */
                    errdetail!(
                        "%s check of %s is active.",
                        c"strict_multi_assignment".as_ptr(),
                        if strict_multiassignment_level == ERROR {
                            c"extra_errors".as_ptr()
                        } else {
                            c"extra_warnings".as_ptr()
                        }
                    ),
                    errhint!("Make sure the query returns the exact list of columns.")
                );
            }
        }

        return;
    }

    elog!(
        ERROR,
        "unsupported target type: %d",
        (*target).dtype as c_int
    );
}

/*
 * compatible_tupdescs: detect whether two tupdescs are physically compatible
 *
 * TRUE indicates that a tuple satisfying src_tupdesc can be used directly as
 * a value for a composite variable using dst_tupdesc.
 */
unsafe fn compatible_tupdescs(src_tupdesc: TupleDesc, dst_tupdesc: TupleDesc) -> bool {
    let mut i: c_int;

    /* Possibly we could allow src_tupdesc to have extra columns? */
    if (*dst_tupdesc).natts != (*src_tupdesc).natts {
        return false;
    }

    i = 0;
    while i < (*dst_tupdesc).natts {
        let dattr: Form_pg_attribute = TupleDescAttr(dst_tupdesc, i);
        let sattr: Form_pg_attribute = TupleDescAttr(src_tupdesc, i);

        if (*dattr).attisdropped != (*sattr).attisdropped {
            return false;
        }
        if !(*dattr).attisdropped {
            /* Normal columns must match by type and typmod */
            if (*dattr).atttypid != (*sattr).atttypid
                || ((*dattr).atttypmod >= 0 && (*dattr).atttypmod != (*sattr).atttypmod)
            {
                return false;
            }
        } else {
            /* Dropped columns are OK as long as length/alignment match */
            if (*dattr).attlen != (*sattr).attlen || (*dattr).attalign != (*sattr).attalign {
                return false;
            }
        }
        i += 1;
    }
    true
}

/* ----------
 * make_tuple_from_row		Make a tuple from the values of a row object
 *
 * A NULL return indicates rowtype mismatch; caller must raise suitable error
 *
 * The result tuple is freshly palloc'd in caller's context.  Some junk
 * may be left behind in eval_mcontext, too.
 * ----------
 */
unsafe fn make_tuple_from_row(
    estate: *mut PLpgSQL_execstate,
    row: *mut PLpgSQL_row,
    tupdesc: TupleDesc,
) -> HeapTuple {
    let natts: c_int = (*tupdesc).natts;
    let tuple: HeapTuple;
    let dvalues: *mut Datum;
    let nulls: *mut bool;
    let mut i: c_int;

    if natts != (*row).nfields {
        return null_mut();
    }

    dvalues = eval_mcontext_alloc0(estate, (natts as Size).wrapping_mul(size_of::<Datum>()))
        as *mut Datum;
    nulls =
        eval_mcontext_alloc(estate, (natts as Size).wrapping_mul(size_of::<bool>())) as *mut bool;

    i = 0;
    while i < natts {
        let mut fieldtypeid: Oid = InvalidOid; /* uninitialized in the C */
        let mut fieldtypmod: int32 = 0; /* uninitialized in the C */

        if (*TupleDescAttr(tupdesc, i)).attisdropped {
            *nulls.add(i as usize) = true; /* leave the column as null */
            i += 1;
            continue;
        }

        exec_eval_datum(
            estate,
            *(*estate)
                .datums
                .add(*(*row).varnos.add(i as usize) as usize),
            &raw mut fieldtypeid,
            &raw mut fieldtypmod,
            dvalues.add(i as usize),
            nulls.add(i as usize),
        );
        if fieldtypeid != (*TupleDescAttr(tupdesc, i)).atttypid {
            return null_mut();
        }
        /* XXX should we insist on typmod match, too? */
        i += 1;
    }

    tuple = heap_form_tuple(tupdesc, dvalues, nulls);

    tuple
}

/*
 * deconstruct_composite_datum		extract tuple+tupdesc from composite Datum
 *
 * The caller must supply a HeapTupleData variable, in which we set up a
 * tuple header pointing to the composite datum's body.  To make the tuple
 * value outlive that variable, caller would need to apply heap_copytuple...
 * but current callers only need a short-lived tuple value anyway.
 *
 * Returns a pointer to the TupleDesc of the datum's rowtype.
 * Caller is responsible for calling ReleaseTupleDesc when done with it.
 *
 * Note: it's caller's responsibility to be sure value is of composite type.
 * Also, best to call this in a short-lived context, as it might leak memory.
 */
unsafe fn deconstruct_composite_datum(value: Datum, tmptup: *mut HeapTupleData) -> TupleDesc {
    let td: HeapTupleHeader;
    let tupdesc: TupleDesc;
    let tupType: Oid;
    let tupTypmod: int32;

    /* Get tuple body (note this could involve detoasting) */
    td = DatumGetHeapTupleHeader(value);

    /* Build a temporary HeapTuple control structure */
    (*tmptup).t_len = HeapTupleHeaderGetDatumLength(td);
    ItemPointerSetInvalid(&raw mut (*tmptup).t_self);
    (*tmptup).t_tableOid = InvalidOid;
    (*tmptup).t_data = td;

    /* Extract rowtype info and find a tupdesc */
    tupType = HeapTupleHeaderGetTypeId(td);
    tupTypmod = HeapTupleHeaderGetTypMod(td);
    tupdesc = lookup_rowtype_tupdesc(tupType, tupTypmod);

    /*
     * The tuple might have a different version than the tupledesc. We could
     * check this in all callers instead, but duplicating the check doesn't
     * make a whole lot of sense.
     *
     * XXX: It'd be much better if we had a core API that wrapped all this,
     * there are many copies of this around our tree and extensions.
     */
    if HeapTupleHeaderIsVersionedDatum(td) {
        heap_datum_check(td, tupdesc);
    }

    tupdesc
}

/*
 * Verify that the tuple held by srcerh may be copied directly into dsterh.
 *
 * It's possible that the tupledescs for the source and target have been built
 * at different times. If so, check if they're incompatible - in that case we
 * have no choice but to error out.
 *
 * XXX: It'd be nicer to do this in the ERH layer, but that'd require a few
 * more changes and would make it harder to emit a somewhat understandable
 * error message.
 */
unsafe fn check_record_tupdescs_match(
    srcerh: *mut ExpandedRecordHeader,
    dsterh: *mut ExpandedRecordHeader,
) {
    pg_func!(check_record_tupdescs_match);
    Assert!((*srcerh).er_typeid == (*dsterh).er_typeid);

    /* very common fastpath */
    if (*srcerh).er_tupdesc_id == (*dsterh).er_tupdesc_id {
        return;
    }

    /*
     * Note that we intentionally don't use equalTupleDescs() here, since that
     * flags even harmless differences between the descriptors.
     */
    if !compatible_tupdescs(
        expanded_record_get_tupdesc(srcerh),
        expanded_record_get_tupdesc(dsterh),
    ) {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("assigned value is incompatible with the variable's type"),
            errdetail!(
                "A variable can retain the type definition established when it was first used."
            )
        );
    }
}

/*
 * exec_move_row_from_datum		Move a composite Datum into a record or row
 *
 * This is equivalent to deconstruct_composite_datum() followed by
 * exec_move_row(), but we can optimize things if the Datum is an
 * expanded-record reference.
 *
 * Note: it's caller's responsibility to be sure value is of composite type.
 */
unsafe fn exec_move_row_from_datum(
    estate: *mut PLpgSQL_execstate,
    target: *mut PLpgSQL_variable,
    value: Datum,
) {
    /* Check to see if source is an expanded record */
    if VARATT_IS_EXTERNAL_EXPANDED(DatumGetPointer(value)) {
        let erh: *mut ExpandedRecordHeader = DatumGetEOHP(value) as *mut ExpandedRecordHeader;
        let mut newerh: *mut ExpandedRecordHeader = null_mut();

        Assert!((*erh).er_magic == ER_MAGIC as c_int);

        /* These cases apply if the target is record not row... */
        if (*target).dtype == PLPGSQL_DTYPE_REC {
            let rec: *mut PLpgSQL_rec = target as *mut PLpgSQL_rec;

            /*
             * If it's the same record already stored in the variable, do
             * nothing.  This would happen only in silly cases like "r := r",
             * but we need some check to avoid possibly freeing the variable's
             * live value below.  Note that this applies even if what we have
             * is a R/O pointer.
             */
            if erh == (*rec).erh {
                return;
            }

            /*
             * Make sure rec->rectypeid is up-to-date before using it.
             */
            revalidate_rectypeid(rec);

            /*
             * If we have a R/W pointer, we're allowed to just commandeer
             * ownership of the expanded record.  If it's of the right type to
             * put into the record variable, do that.  (Note we don't accept
             * an expanded record of a composite-domain type as a RECORD
             * value.  We'll treat it as the base composite type instead;
             * compare logic in make_expanded_record_for_rec.)
             */
            if VARATT_IS_EXTERNAL_EXPANDED_RW(DatumGetPointer(value))
                && ((*rec).rectypeid == (*erh).er_decltypeid
                    || ((*rec).rectypeid == RECORDOID as Oid && !ExpandedRecordIsDomain(erh)))
            {
                assign_record_var(estate, rec, erh);
                return;
            }

            /*
             * If we already have an expanded record object in the target
             * variable, and the source record contains a valid tuple
             * representation with the right rowtype, then we can skip making
             * a new expanded record and just assign the tuple with
             * expanded_record_set_tuple.  (We can't do the equivalent if we
             * have to do field-by-field assignment, since that wouldn't be
             * atomic if there's an error.)  We consider that there's a
             * rowtype match only if it's the same named composite type or
             * same registered rowtype; checking for matches of anonymous
             * rowtypes would be more expensive than this is worth.
             */
            if !(*rec).erh.is_null()
                && ((*erh).flags & ER_FLAG_FVALUE_VALID as c_int) != 0
                && (*erh).er_typeid == (*(*rec).erh).er_typeid
                && ((*erh).er_typeid != RECORDOID as Oid
                    || ((*erh).er_typmod == (*(*rec).erh).er_typmod && (*erh).er_typmod >= 0))
            {
                /*
                 * Check if the tuple descriptors are compatible. It may seem
                 * tempting to just not enter the surrounding "if" if the
                 * er_tupdesc_id doesn't match, but the fieldwise-assignment
                 * path differs behaviorally, due to not copying the ctid
                 * along. As the er_tupdesc_id can increment due to
                 * invalidation processing, that would lead to unpredictable
                 * behavior.
                 */
                check_record_tupdescs_match(erh, (*rec).erh);
                expanded_record_set_tuple((*rec).erh, (*erh).fvalue, true, !(*estate).atomic);
                return;
            }

            /*
             * Otherwise we're gonna need a new expanded record object.  Make
             * it here in hopes of piggybacking on the source object's
             * previous typcache lookup.
             */
            newerh = make_expanded_record_for_rec(estate, rec, null_mut(), erh);

            /*
             * If the expanded record contains a valid tuple representation,
             * and we don't need rowtype conversion, then just copying the
             * tuple is probably faster than field-by-field processing.  (This
             * isn't duplicative of the previous check, since here we will
             * catch the case where the record variable was previously empty.)
             */
            if ((*erh).flags & ER_FLAG_FVALUE_VALID as c_int) != 0
                && ((*rec).rectypeid == RECORDOID as Oid || (*rec).rectypeid == (*erh).er_typeid)
            {
                /* check comment above previous call */
                check_record_tupdescs_match(erh, newerh);
                expanded_record_set_tuple(newerh, (*erh).fvalue, true, !(*estate).atomic);
                assign_record_var(estate, rec, newerh);
                return;
            }

            /*
             * Need to special-case empty source record, else code below would
             * leak newerh.
             */
            if ExpandedRecordIsEmpty(erh) {
                /* Set newerh to a row of NULLs */
                deconstruct_expanded_record(newerh);
                assign_record_var(estate, rec, newerh);
                return;
            }
        } /* end of record-target-only cases */

        /*
         * If the source expanded record is empty, we should treat that like a
         * NULL tuple value.  (We're unlikely to see such a case, but we must
         * check this; deconstruct_expanded_record would cause a change of
         * logical state, which is not OK.)
         */
        if ExpandedRecordIsEmpty(erh) {
            exec_move_row(estate, target, null_mut(), expanded_record_get_tupdesc(erh));
            return;
        }

        /*
         * Otherwise, ensure that the source record is deconstructed, and
         * assign from its field values.
         */
        deconstruct_expanded_record(erh);
        exec_move_row_from_fields(
            estate,
            target,
            newerh,
            (*erh).dvalues,
            (*erh).dnulls,
            expanded_record_get_tupdesc(erh),
        );
    } else {
        /*
         * Nope, we've got a plain composite Datum.  Deconstruct it; but we
         * don't use deconstruct_composite_datum(), because we may be able to
         * skip calling lookup_rowtype_tupdesc().
         */
        let td: HeapTupleHeader;
        let mut tmptup: HeapTupleData = zeroed(); /* uninitialized in the C */
        let tupType: Oid;
        let tupTypmod: int32;
        let tupdesc: TupleDesc;
        let oldcontext: MemoryContext;

        /* Ensure that any detoasted data winds up in the eval_mcontext */
        oldcontext = MemoryContextSwitchTo(get_eval_mcontext(estate));
        /* Get tuple body (note this could involve detoasting) */
        td = DatumGetHeapTupleHeader(value);
        MemoryContextSwitchTo(oldcontext);

        /* Build a temporary HeapTuple control structure */
        tmptup.t_len = HeapTupleHeaderGetDatumLength(td);
        ItemPointerSetInvalid(&raw mut tmptup.t_self);
        tmptup.t_tableOid = InvalidOid;
        tmptup.t_data = td;

        /* Extract rowtype info */
        tupType = HeapTupleHeaderGetTypeId(td);
        tupTypmod = HeapTupleHeaderGetTypMod(td);

        /* Now, if the target is record not row, maybe we can optimize ... */
        if (*target).dtype == PLPGSQL_DTYPE_REC {
            let rec: *mut PLpgSQL_rec = target as *mut PLpgSQL_rec;

            /*
             * If we already have an expanded record object in the target
             * variable, and the source datum has a matching rowtype, then we
             * can skip making a new expanded record and just assign the tuple
             * with expanded_record_set_tuple.  We consider that there's a
             * rowtype match only if it's the same named composite type or
             * same registered rowtype.  (Checking to reject an anonymous
             * rowtype here should be redundant, but let's be safe.)
             */
            if !(*rec).erh.is_null()
                && tupType == (*(*rec).erh).er_typeid
                && (tupType != RECORDOID as Oid
                    || (tupTypmod == (*(*rec).erh).er_typmod && tupTypmod >= 0))
            {
                expanded_record_set_tuple((*rec).erh, &raw mut tmptup, true, !(*estate).atomic);
                return;
            }

            /*
             * If the source datum has a rowtype compatible with the target
             * variable, just build a new expanded record and assign the tuple
             * into it.  Using make_expanded_record_from_typeid() here saves
             * one typcache lookup compared to the code below.
             */
            if (*rec).rectypeid == RECORDOID as Oid || (*rec).rectypeid == tupType {
                let newerh: *mut ExpandedRecordHeader;
                let mcontext: MemoryContext = get_eval_mcontext(estate);

                newerh = make_expanded_record_from_typeid(tupType, tupTypmod, mcontext);
                expanded_record_set_tuple(newerh, &raw mut tmptup, true, !(*estate).atomic);
                assign_record_var(estate, rec, newerh);
                return;
            }

            /*
             * Otherwise, we're going to need conversion, so fall through to
             * do it the hard way.
             */
        }

        /*
         * ROW target, or unoptimizable RECORD target, so we have to expend a
         * lookup to obtain the source datum's tupdesc.
         */
        tupdesc = lookup_rowtype_tupdesc(tupType, tupTypmod);

        /* Do the move */
        exec_move_row(estate, target, &raw mut tmptup, tupdesc);

        /* Release tupdesc usage count */
        ReleaseTupleDesc(tupdesc);
    }
}

/*
 * If we have not created an expanded record to hold the record variable's
 * value, do so.  The expanded record will be "empty", so this does not
 * change the logical state of the record variable: it's still NULL.
 * However, now we'll have a tupdesc with which we can e.g. look up fields.
 */
unsafe fn instantiate_empty_record_variable(estate: *mut PLpgSQL_execstate, rec: *mut PLpgSQL_rec) {
    pg_func!(instantiate_empty_record_variable);
    Assert!((*rec).erh.is_null()); /* else caller error */

    /* If declared type is RECORD, we can't instantiate */
    if (*rec).rectypeid == RECORDOID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("record \"%s\" is not assigned yet", (*rec).refname),
            errdetail!("The tuple structure of a not-yet-assigned record is indeterminate.")
        );
    }

    /* Make sure rec->rectypeid is up-to-date before using it */
    revalidate_rectypeid(rec);

    /* OK, do it */
    (*rec).erh = make_expanded_record_from_typeid((*rec).rectypeid, -1, (*estate).datum_context);
}

/* ----------
 * convert_value_to_string			Convert a non-null Datum to C string
 *
 * Note: the result is in the estate's eval_mcontext, and will be cleared
 * by the next exec_eval_cleanup() call.  The invoked output function might
 * leave additional cruft there as well, so just pfree'ing the result string
 * would not be enough to avoid memory leaks if we did not do it like this.
 * In most usages the Datum being passed in is also in that context (if
 * pass-by-reference) and so an exec_eval_cleanup() call is needed anyway.
 *
 * Note: not caching the conversion function lookup is bad for performance.
 * However, this function isn't currently used in any places where an extra
 * catalog lookup or two seems like a big deal.
 * ----------
 */
unsafe fn convert_value_to_string(
    estate: *mut PLpgSQL_execstate,
    value: Datum,
    valtype: Oid,
) -> *mut c_char {
    let result: *mut c_char;
    let oldcontext: MemoryContext;
    let mut typoutput: Oid = InvalidOid; /* uninitialized in the C */
    let mut typIsVarlena: bool = false; /* uninitialized in the C */

    oldcontext = MemoryContextSwitchTo(get_eval_mcontext(estate));
    getTypeOutputInfo(valtype, &raw mut typoutput, &raw mut typIsVarlena);
    result = OidOutputFunctionCall(typoutput, value);
    MemoryContextSwitchTo(oldcontext);

    result
}

/* ----------
 * exec_cast_value			Cast a value if required
 *
 * Note that *isnull is an input and also an output parameter.  While it's
 * unlikely that a cast operation would produce null from non-null or vice
 * versa, that could happen in principle.
 *
 * Note: the estate's eval_mcontext is used for temporary storage, and may
 * also contain the result Datum if we have to do a conversion to a pass-
 * by-reference data type.  Be sure to do an exec_eval_cleanup() call when
 * done with the result.
 * ----------
 */
/* (Port: static inline in the C; extern "C" here, since plpgsql_estate_setup hands its address to the plugin.) */
#[inline]
unsafe extern "C" fn exec_cast_value(
    estate: *mut PLpgSQL_execstate,
    mut value: Datum,
    isnull: *mut bool,
    valtype: Oid,
    valtypmod: int32,
    reqtype: Oid,
    reqtypmod: int32,
) -> Datum {
    /*
     * If the type of the given value isn't what's requested, convert it.
     */
    if valtype != reqtype || (valtypmod != reqtypmod && reqtypmod != -1) {
        /* We keep the slow path out-of-line. */
        value = do_cast_value(
            estate, value, isnull, valtype, valtypmod, reqtype, reqtypmod,
        );
    }

    value
}

/* ----------
 * do_cast_value			Slow path for exec_cast_value.
 * ----------
 */
unsafe fn do_cast_value(
    estate: *mut PLpgSQL_execstate,
    mut value: Datum,
    isnull: *mut bool,
    valtype: Oid,
    valtypmod: int32,
    reqtype: Oid,
    reqtypmod: int32,
) -> Datum {
    let cast_entry: *mut plpgsql_CastHashEntry;

    cast_entry = get_cast_hashentry(estate, valtype, valtypmod, reqtype, reqtypmod);
    if !cast_entry.is_null() {
        let econtext: *mut ExprContext = (*estate).eval_econtext;
        let oldcontext: MemoryContext;

        oldcontext = MemoryContextSwitchTo(get_eval_mcontext(estate));

        (*econtext).caseValue_datum = value;
        (*econtext).caseValue_isNull = *isnull;

        (*cast_entry).cast_in_use = true;

        value = ExecEvalExpr((*cast_entry).cast_exprstate, econtext, isnull);

        (*cast_entry).cast_in_use = false;

        MemoryContextSwitchTo(oldcontext);
    }

    value
}

/* ----------
 * get_cast_hashentry			Look up how to perform a type cast
 *
 * Returns a plpgsql_CastHashEntry if an expression has to be evaluated,
 * or NULL if the cast is a mere no-op relabeling.  If there's work to be
 * done, the cast_exprstate field contains an expression evaluation tree
 * based on a CaseTestExpr input, and the cast_in_use field should be set
 * true while executing it.
 * ----------
 */
unsafe fn get_cast_hashentry(
    estate: *mut PLpgSQL_execstate,
    srctype: Oid,
    srctypmod: int32,
    dsttype: Oid,
    dsttypmod: int32,
) -> *mut plpgsql_CastHashEntry {
    pg_func!(get_cast_hashentry);
    let mut cast_key: plpgsql_CastHashKey = zeroed(); /* uninitialized in the C */
    let cast_entry: *mut plpgsql_CastHashEntry;
    let expr_entry: *mut plpgsql_CastExprHashEntry;
    let mut found: bool = false; /* uninitialized in the C */
    let curlxid: LocalTransactionId;
    let mut oldcontext: MemoryContext;

    /* Look for existing entry */
    cast_key.srctype = srctype;
    cast_key.dsttype = dsttype;
    cast_key.srctypmod = srctypmod;
    cast_key.dsttypmod = dsttypmod;
    cast_entry = hash_search(
        (*estate).cast_hash,
        &raw const cast_key as *const c_void,
        HASH_ENTER,
        &raw mut found,
    ) as *mut plpgsql_CastHashEntry;
    if !found {
        /* initialize if new entry */
        /* We need a second lookup to see if a cast_expr_hash entry exists */
        expr_entry = hash_search(
            cast_expr_hash,
            &raw const cast_key as *const c_void,
            HASH_ENTER,
            &raw mut found,
        ) as *mut plpgsql_CastExprHashEntry;
        if !found {
            /* initialize if new expr entry */
            (*expr_entry).cast_cexpr = null_mut();
        }

        (*cast_entry).cast_centry = expr_entry;
        (*cast_entry).cast_exprstate = null_mut();
        (*cast_entry).cast_in_use = false;
        (*cast_entry).cast_lxid = InvalidLocalTransactionId as LocalTransactionId;
    } else {
        /* Use always-valid link to avoid a second hash lookup */
        expr_entry = (*cast_entry).cast_centry;
    }

    if (*expr_entry).cast_cexpr.is_null() || !(*(*expr_entry).cast_cexpr).is_valid {
        /*
         * We've not looked up this coercion before, or we have but the cached
         * expression has been invalidated.
         */
        let mut cast_expr: *mut Node;
        let cast_cexpr: *mut CachedExpression;
        let placeholder: *mut CaseTestExpr;

        /*
         * Drop old cached expression if there is one.
         */
        if !(*expr_entry).cast_cexpr.is_null() {
            FreeCachedExpression((*expr_entry).cast_cexpr);
            (*expr_entry).cast_cexpr = null_mut();
        }

        /*
         * Since we could easily fail (no such coercion), construct a
         * temporary coercion expression tree in the short-lived
         * eval_mcontext, then if successful save it as a CachedExpression.
         */
        oldcontext = MemoryContextSwitchTo(get_eval_mcontext(estate));

        /*
         * We use a CaseTestExpr as the base of the coercion tree, since it's
         * very cheap to insert the source value for that.
         */
        placeholder = makeNode::<CaseTestExpr>(T_CaseTestExpr);
        (*placeholder).typeId = srctype;
        (*placeholder).typeMod = srctypmod;
        (*placeholder).collation = get_typcollation(srctype);

        /*
         * Apply coercion.  We use the special coercion context
         * COERCION_PLPGSQL to match plpgsql's historical behavior, namely
         * that any cast not available at ASSIGNMENT level will be implemented
         * as an I/O coercion.  (It's somewhat dubious that we prefer I/O
         * coercion over cast pathways that exist at EXPLICIT level.  Changing
         * that would cause assorted minor behavioral differences though, and
         * a user who wants the explicit-cast behavior can always write an
         * explicit cast.)
         *
         * If source type is UNKNOWN, coerce_to_target_type will fail (it only
         * expects to see that for Const input nodes), so don't call it; we'll
         * apply CoerceViaIO instead.  Likewise, it doesn't currently work for
         * coercing RECORD to some other type, so skip for that too.
         */
        if srctype == UNKNOWNOID as Oid || srctype == RECORDOID as Oid {
            cast_expr = null_mut();
        } else {
            cast_expr = coerce_to_target_type(
                null_mut(),
                placeholder as *mut Node,
                srctype,
                dsttype,
                dsttypmod,
                COERCION_PLPGSQL,
                COERCE_IMPLICIT_CAST,
                -1,
            );
        }

        /*
         * If there's no cast path according to the parser, fall back to using
         * an I/O coercion; this is semantically dubious but matches plpgsql's
         * historical behavior.  We would need something of the sort for
         * UNKNOWN literals in any case.  The only case we reject is casting
         * to/from INTERNAL.  (Other than that case, this is probably now only
         * reachable in the case where srctype is UNKNOWN/RECORD.)
         */
        if cast_expr.is_null() {
            let iocoerce: *mut CoerceViaIO = makeNode::<CoerceViaIO>(T_CoerceViaIO);

            if srctype == INTERNALOID as Oid || dsttype == INTERNALOID as Oid {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_CANNOT_COERCE),
                    errmsg!(
                        "cannot cast type %s to %s",
                        format_type_be(srctype),
                        format_type_be(dsttype)
                    )
                );
            }

            (*iocoerce).arg = placeholder as *mut Expr;
            (*iocoerce).resulttype = dsttype;
            (*iocoerce).resultcollid = InvalidOid;
            (*iocoerce).coerceformat = COERCE_IMPLICIT_CAST;
            (*iocoerce).location = -1;
            cast_expr = iocoerce as *mut Node;
            if dsttypmod != -1 {
                cast_expr = coerce_to_target_type(
                    null_mut(),
                    cast_expr,
                    dsttype,
                    dsttype,
                    dsttypmod,
                    COERCION_ASSIGNMENT,
                    COERCE_IMPLICIT_CAST,
                    -1,
                );
            }
        }

        /* Note: we don't bother labeling the expression tree with collation */

        /* Plan the expression and build a CachedExpression */
        cast_cexpr = GetCachedExpression(cast_expr);
        cast_expr = (*cast_cexpr).expr;

        /* Detect whether we have a no-op (RelabelType) coercion */
        if IsA(cast_expr, T_RelabelType)
            && (*(cast_expr as *mut RelabelType)).arg == placeholder as *mut Expr
        {
            cast_expr = null_mut();
        }

        /* Now we can fill in the expression hashtable entry. */
        (*expr_entry).cast_cexpr = cast_cexpr;
        (*expr_entry).cast_expr = cast_expr as *mut Expr;

        /* Be sure to reset the exprstate hashtable entry, too. */
        (*cast_entry).cast_exprstate = null_mut();
        (*cast_entry).cast_in_use = false;
        (*cast_entry).cast_lxid = InvalidLocalTransactionId as LocalTransactionId;

        MemoryContextSwitchTo(oldcontext);
    }

    /* Done if we have determined that this is a no-op cast. */
    if (*expr_entry).cast_expr.is_null() {
        return null_mut();
    }

    /*
     * Prepare the expression for execution, if it's not been done already in
     * the current transaction; also, if it's marked busy in the current
     * transaction, abandon that expression tree and build a new one, so as to
     * avoid potential problems with recursive cast expressions and failed
     * executions.  (We will leak some memory intra-transaction if that
     * happens a lot, but we don't expect it to.)  It's okay to update the
     * hash table with the new tree because all plpgsql functions within a
     * given transaction share the same simple_eval_estate.  (Well, regular
     * functions do; DO blocks have private simple_eval_estates, and private
     * cast hash tables to go with them.)
     */
    curlxid = (*MyProc).vxid.lxid;
    if (*cast_entry).cast_lxid != curlxid || (*cast_entry).cast_in_use {
        oldcontext = MemoryContextSwitchTo((*(*estate).simple_eval_estate).es_query_cxt);
        (*cast_entry).cast_exprstate = ExecInitExpr((*expr_entry).cast_expr, null_mut());
        (*cast_entry).cast_in_use = false;
        (*cast_entry).cast_lxid = curlxid;
        MemoryContextSwitchTo(oldcontext);
    }

    cast_entry
}

/* ----------
 * exec_simple_check_plan -		Check if a plan is simple enough to
 *								be evaluated by ExecEvalExpr() instead
 *								of SPI.
 *
 * Note: the refcount manipulations in this function assume that expr->plan
 * is a "saved" SPI plan.  That's a bit annoying from the caller's standpoint,
 * but it's otherwise difficult to avoid leaking the plan on failure.
 * ----------
 */
unsafe fn exec_simple_check_plan(estate: *mut PLpgSQL_execstate, expr: *mut PLpgSQL_expr) {
    let plansources: *mut List;
    let plansource: *mut CachedPlanSource;
    let cplan: *mut CachedPlan;
    let oldcontext: MemoryContext;

    /*
     * Initialize to "not simple", and reset R/W optimizability.
     */
    (*expr).expr_simple_expr = null_mut();
    (*expr).expr_rwopt = PLPGSQL_RWOPT_UNKNOWN;
    (*expr).expr_rw_param = null_mut();

    /*
     * Check the analyzed-and-rewritten form of the query to see if we will be
     * able to treat it as a simple expression.  Since this function is only
     * called immediately after creating the CachedPlanSource, we need not
     * worry about the query being stale.
     */
    if !exec_is_simple_query(expr) {
        return;
    }

    /* exec_is_simple_query verified that there's just one CachedPlanSource */
    plansources = SPI_plan_get_plan_sources((*expr).plan);
    plansource = *linitial(plansources) as *mut CachedPlanSource;

    /*
     * Get the generic plan for the query.  If replanning is needed, do that
     * work in the eval_mcontext.  (Note that replanning could throw an error,
     * in which case the expr is left marked "not simple", which is fine.)
     */
    oldcontext = MemoryContextSwitchTo(get_eval_mcontext(estate));
    cplan = SPI_plan_get_cached_plan((*expr).plan);
    MemoryContextSwitchTo(oldcontext);

    /* Can't fail, because we checked for a single CachedPlanSource above */
    Assert!(!cplan.is_null());

    /*
     * Verify that plancache.c thinks the plan is simple enough to use
     * CachedPlanIsSimplyValid.  Given the restrictions above, it's unlikely
     * that this could fail, but if it does, just treat plan as not simple. On
     * success, save a refcount on the plan in the simple-expression resowner.
     */
    if CachedPlanAllowsSimpleValidityCheck(plansource, cplan, (*estate).simple_eval_resowner) {
        /* Remember that we have the refcount */
        (*expr).expr_simple_plansource = plansource;
        (*expr).expr_simple_plan = cplan;
        (*expr).expr_simple_plan_lxid = (*MyProc).vxid.lxid;

        /* Share the remaining work with the replan code path */
        exec_save_simple_expr(expr, cplan);
    }

    /*
     * Release the plan refcount obtained by SPI_plan_get_cached_plan.  (This
     * refcount is held by the wrong resowner, so we can't just repurpose it.)
     */
    ReleaseCachedPlan(cplan, CurrentResourceOwner);
}

/*
 * exec_is_simple_query - precheck a query tree to see if it might be simple
 *
 * Check the analyzed-and-rewritten form of a query to see if we will be
 * able to treat it as a simple expression.  It is caller's responsibility
 * that the CachedPlanSource be up-to-date.
 */
unsafe fn exec_is_simple_query(expr: *mut PLpgSQL_expr) -> bool {
    let plansources: *mut List;
    let plansource: *mut CachedPlanSource;
    let query: *mut Query;

    /*
     * We can only test queries that resulted in exactly one CachedPlanSource.
     */
    plansources = SPI_plan_get_plan_sources((*expr).plan);
    if list_length(plansources) != 1 {
        return false;
    }
    plansource = *linitial(plansources) as *mut CachedPlanSource;

    /*
     * 1. There must be one single querytree.
     */
    if list_length((*plansource).query_list) != 1 {
        return false;
    }
    query = *linitial((*plansource).query_list) as *mut Query;

    /*
     * 2. It must be a plain SELECT query without any input tables.
     */
    if !IsA(query, T_Query) {
        return false;
    }
    if (*query).commandType != CMD_SELECT {
        return false;
    }
    if !(*query).rtable.is_null() {
        return false;
    }

    /*
     * 3. Can't have any subplans, aggregates, qual clauses either.  (These
     * tests should generally match what inline_function() checks before
     * inlining a SQL function; otherwise, inlining could change our
     * conclusion about whether an expression is simple, which we don't want.)
     */
    if (*query).hasAggs
        || (*query).hasWindowFuncs
        || (*query).hasTargetSRFs
        || (*query).hasSubLinks
        || !(*query).cteList.is_null()
        || !(*(*query).jointree).fromlist.is_null()
        || !(*(*query).jointree).quals.is_null()
        || !(*query).groupClause.is_null()
        || !(*query).groupingSets.is_null()
        || !(*query).havingQual.is_null()
        || !(*query).windowClause.is_null()
        || !(*query).distinctClause.is_null()
        || !(*query).sortClause.is_null()
        || !(*query).limitOffset.is_null()
        || !(*query).limitCount.is_null()
        || !(*query).setOperations.is_null()
    {
        return false;
    }

    /*
     * 4. The query must have a single attribute as result.
     */
    if list_length((*query).targetList) != 1 {
        return false;
    }

    /*
     * OK, we can treat it as a simple plan.
     */
    true
}

/*
 * exec_save_simple_expr --- extract simple expression from CachedPlan
 */
unsafe fn exec_save_simple_expr(expr: *mut PLpgSQL_expr, cplan: *mut CachedPlan) {
    pg_func!(exec_save_simple_expr);
    let stmt: *mut PlannedStmt;
    let mut plan: *mut Plan;
    let mut tle_expr: *mut Expr;

    /*
     * Given the checks that exec_simple_check_plan did, none of the Asserts
     * here should ever fail.
     */

    /* Extract the single PlannedStmt */
    Assert!(list_length((*cplan).stmt_list) == 1);
    stmt = linitial_node::<PlannedStmt>(T_PlannedStmt, (*cplan).stmt_list);
    Assert!((*stmt).commandType == CMD_SELECT);

    /*
     * Ordinarily, the plan node should be a simple Result.  However, if
     * debug_parallel_query is on, the planner might've stuck a Gather node
     * atop that; and/or if this plan is for a scrollable cursor, the planner
     * might've stuck a Material node atop it.  The simplest way to deal with
     * this is to look through the Gather and/or Material nodes.  The upper
     * node's tlist would normally contain a Var referencing the child node's
     * output ... but setrefs.c might also have copied a Const as-is.
     */
    plan = (*stmt).planTree;
    loop {
        /* Extract the single tlist expression */
        Assert!(list_length((*plan).targetlist) == 1);
        tle_expr = (*linitial_node::<TargetEntry>(T_TargetEntry, (*plan).targetlist)).expr;

        if IsA(plan, T_Result) {
            Assert!(
                (*plan).lefttree.is_null()
                    && (*plan).righttree.is_null()
                    && (*plan).initPlan.is_null()
                    && (*plan).qual.is_null()
                    && (*(plan as *mut pg_sys::Result)).resconstantqual.is_null()
            );
            break;
        } else if IsA(plan, T_Gather) || IsA(plan, T_Material) {
            Assert!(
                !(*plan).lefttree.is_null()
                    && (*plan).righttree.is_null()
                    && (*plan).initPlan.is_null()
                    && (*plan).qual.is_null()
            );
            /* If setrefs.c copied up a Const, no need to look further */
            if IsA(tle_expr, T_Const) {
                break;
            }
            /* Otherwise, it better be an outer Var */
            Assert!(IsA(tle_expr, T_Var));
            Assert!((*(tle_expr as *mut Var)).varno == OUTER_VAR);
            /* Descend to the child node */
            plan = (*plan).lefttree;
        } else {
            elog!(
                ERROR,
                "unexpected plan node type: %d",
                nodeTag(plan) as c_int
            );
        }
    }

    /*
     * Save the simple expression, and initialize state to "not valid in
     * current transaction".
     */
    (*expr).expr_simple_expr = tle_expr;
    (*expr).expr_simple_state = null_mut();
    (*expr).expr_simple_in_use = false;
    (*expr).expr_simple_lxid = InvalidLocalTransactionId as LocalTransactionId;
    /* Also stash away the expression result type */
    (*expr).expr_simple_type = exprType(tle_expr as *mut Node);
    (*expr).expr_simple_typmod = exprTypmod(tle_expr as *mut Node);
    /* We also want to remember if it is immutable or not */
    (*expr).expr_simple_mutable = contain_mutable_functions(tle_expr as *mut Node);
}

/*
 * exec_check_rw_parameter --- can we pass expanded object as read/write param?
 *
 * There are two separate cases in which we can optimize an update to a
 * variable that has a read/write expanded value by letting the called
 * expression operate directly on the expanded value.  In both cases we
 * are considering assignments like "var := array_append(var, foo)" where
 * the assignment target is also an input to the RHS expression.
 *
 * Case 1 (RWOPT_TRANSFER rule): if the variable is "local" in the sense that
 * its declaration is not outside any BEGIN...EXCEPTION block surrounding the
 * assignment, then we do not need to worry about preserving its value if the
 * RHS expression throws an error.  If in addition the variable is referenced
 * exactly once in the RHS expression, then we can optimize by converting the
 * read/write expanded value into a transient value within the expression
 * evaluation context, and then setting the variable's recorded value to NULL
 * to prevent double-free attempts.  This works regardless of any other
 * details of the RHS expression.  If the expression eventually returns that
 * same expanded object (possibly modified) then the variable will re-acquire
 * ownership; while if it returns something else or throws an error, the
 * expanded object will be discarded as part of cleanup of the evaluation
 * context.
 *
 * Case 2 (RWOPT_INPLACE rule): if we have a non-local assignment or if
 * it looks like "var := array_append(var, var[1])" with multiple references
 * to the target variable, then we can't use case 1.  Nonetheless, if the
 * top-level function is trusted not to corrupt its argument in case of an
 * error, then when the var has an expanded object as value, it is safe to
 * pass the value as a read/write pointer to the top-level function and let
 * the function modify the value in-place.  (Any other references have to be
 * passed as read-only pointers as usual.)  Only the top-level function has to
 * be trusted, since if anything further down fails, the object hasn't been
 * modified yet.
 *
 * This function checks to see if the assignment is optimizable according
 * to either rule, and updates expr->expr_rwopt accordingly.  In addition,
 * it sets expr->expr_rw_param to the address of the Param within the
 * expression that can be passed as read/write (there can be only one);
 * or to NULL when there is no safe Param.
 *
 * Note that this mechanism intentionally allows just one Param to emit a
 * read/write pointer; in case 2, the expression could contain other Params
 * referencing the target variable, but those must be treated as read-only.
 *
 * Also note that we only apply this optimization within simple expressions.
 * There's no point in it for non-simple expressions, because the
 * exec_run_select code path will flatten any expanded result anyway.
 */
unsafe fn exec_check_rw_parameter(expr: *mut PLpgSQL_expr, paramid: c_int) {
    let mut sexpr: *mut Expr = (*expr).expr_simple_expr;
    let funcid: Oid;
    let fargs: *mut List;
    let prosupport: Oid;

    /* Assume unsafe */
    (*expr).expr_rwopt = PLPGSQL_RWOPT_NOPE;
    (*expr).expr_rw_param = null_mut();

    /* Shouldn't be here for non-simple expression */
    Assert!(!sexpr.is_null());

    /* Param should match the expression's assignment target, too */
    Assert!(paramid == (*expr).target_param + 1);

    /*
     * If the assignment is to a "local" variable (one whose value won't
     * matter anymore if expression evaluation fails), and this Param is the
     * only reference to that variable in the expression, then we can
     * unconditionally optimize using the "transfer" method.
     */
    if (*expr).target_is_local {
        let mut context: count_param_references_context = zeroed(); /* uninitialized in the C */

        /* See how many references there are, and find one of them */
        context.paramid = paramid;
        context.count = 0;
        context.last_param = null_mut();
        let _ = count_param_references(sexpr as *mut Node, &raw mut context); /* (void) */

        /* If we're here, the expr must contain some reference to the var */
        Assert!(context.count > 0);

        /* If exactly one reference, success! */
        if context.count == 1 {
            (*expr).expr_rwopt = PLPGSQL_RWOPT_TRANSFER;
            (*expr).expr_rw_param = context.last_param;
            return;
        }
    }

    /*
     * Otherwise, see if we can trust the expression's top-level function to
     * apply the "inplace" method.
     *
     * Top level of expression must be a simple FuncExpr, OpExpr, or
     * SubscriptingRef, else we can't identify which function is relevant. But
     * it's okay to look through any RelabelType above that, since that can't
     * fail.
     */
    if IsA(sexpr, T_RelabelType) {
        sexpr = (*(sexpr as *mut RelabelType)).arg;
    }
    if IsA(sexpr, T_FuncExpr) {
        let fexpr: *mut FuncExpr = sexpr as *mut FuncExpr;

        funcid = (*fexpr).funcid;
        fargs = (*fexpr).args;
    } else if IsA(sexpr, T_OpExpr) {
        let opexpr: *mut OpExpr = sexpr as *mut OpExpr;

        funcid = (*opexpr).opfuncid;
        fargs = (*opexpr).args;
    } else if IsA(sexpr, T_SubscriptingRef) {
        let sbsref: *mut SubscriptingRef = sexpr as *mut SubscriptingRef;

        funcid = get_typsubscript((*sbsref).refcontainertype, null_mut());

        /*
         * We assume that only the refexpr and refassgnexpr (if any) are
         * relevant to the support function's decision.  If that turns out to
         * be a bad idea, we could incorporate the subscript expressions into
         * the fargs list somehow.
         */
        fargs = list_make2((*sbsref).refexpr, (*sbsref).refassgnexpr);
    } else {
        return;
    }

    /*
     * The top-level function must be one that can handle in-place update
     * safely.  We allow functions to declare their ability to do that via a
     * support function request.
     */
    prosupport = get_func_support(funcid);
    if OidIsValid(prosupport) {
        let mut req: SupportRequestModifyInPlace = zeroed(); /* uninitialized in the C */
        let param: *mut Param;

        req.type_ = T_SupportRequestModifyInPlace;
        req.funcid = funcid;
        req.args = fargs;
        req.paramid = paramid;

        param = DatumGetPointer(OidFunctionCall1(
            prosupport,
            PointerGetDatum(&raw const req),
        )) as *mut Param;

        if param.is_null() {
            return; /* support function fails */
        }

        /* Verify support function followed the API */
        Assert!(IsA(param, T_Param));
        Assert!((*param).paramkind == PARAM_EXTERN);
        Assert!((*param).paramid == paramid);

        /* Found the Param we want to pass as read/write */
        (*expr).expr_rwopt = PLPGSQL_RWOPT_INPLACE;
        (*expr).expr_rw_param = param;
        /* return; (the C's, at the end of the function) */
    }
}

/*
 * Count Params referencing the specified paramid, and return one of them
 * if there are any.
 *
 * We actually only need to distinguish 0, 1, and N references; so we can
 * abort the tree traversal as soon as we've found two.
 */
unsafe extern "C" fn count_param_references(
    node: *mut Node,
    context: *mut count_param_references_context,
) -> bool {
    if node.is_null() {
        false
    } else if IsA(node, T_Param) {
        let param: *mut Param = node as *mut Param;

        if (*param).paramkind == PARAM_EXTERN && (*param).paramid == (*context).paramid {
            (*context).last_param = param;
            /* (Port: ++(context->count); it stops at 2, so a plain operator.) */
            (*context).count += 1;
            if (*context).count > 1 {
                return true; /* abort tree traversal */
            }
        }
        false
    } else {
        expression_tree_walker(node, count_param_references, context)
    }
}

/*
 * exec_check_assignable --- is it OK to assign to the indicated datum?
 *
 * This should match pl_gram.y's check_assignable().
 */
unsafe fn exec_check_assignable(estate: *mut PLpgSQL_execstate, dno: c_int) {
    pg_func!(exec_check_assignable);
    let datum: *mut PLpgSQL_datum;

    Assert!(dno >= 0 && dno < (*estate).ndatums);
    datum = *(*estate).datums.add(dno as usize);
    match (*datum).dtype {
        PLPGSQL_DTYPE_VAR | PLPGSQL_DTYPE_PROMISE | PLPGSQL_DTYPE_REC => {
            if (*(datum as *mut PLpgSQL_variable)).isconst {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_ERROR_IN_ASSIGNMENT),
                    errmsg!(
                        "variable \"%s\" is declared CONSTANT",
                        (*(datum as *mut PLpgSQL_variable)).refname
                    )
                );
            }
        }
        PLPGSQL_DTYPE_ROW => { /* always assignable; member vars were checked at compile time */ }
        PLPGSQL_DTYPE_RECFIELD => {
            /* assignable if parent record is */
            exec_check_assignable(estate, (*(datum as *mut PLpgSQL_recfield)).recparentno);
        }
        _ => {
            elog!(ERROR, "unrecognized dtype: %d", (*datum).dtype as c_int);
        }
    }
}

/* ----------
 * exec_set_found			Set the global found variable to true/false
 * ----------
 */
unsafe fn exec_set_found(estate: *mut PLpgSQL_execstate, state: bool) {
    let var: *mut PLpgSQL_var;

    var = *(*estate).datums.add((*estate).found_varno as usize) as *mut PLpgSQL_var;

    /*
     * Use pg_assume() to avoid a spurious warning with some compilers, by
     * telling the compiler that the VARATT_IS_EXTERNAL_NON_EXPANDED() branch
     * in assign_simple_var() will never be reached when called from here, due
     * to "found" being a boolean (i.e. a byvalue type), not a varlena.
     */
    pg_assume!((*(*var).datatype).typlen as c_int != -1);

    assign_simple_var(estate, var, BoolGetDatum(state), false, false);
}

/*
 * plpgsql_create_econtext --- create an eval_econtext for the current function
 *
 * We may need to create a new shared_simple_eval_estate too, if there's not
 * one already for the current transaction.  The EState will be cleaned up at
 * transaction end.  Ditto for shared_simple_eval_resowner.
 */
unsafe fn plpgsql_create_econtext(estate: *mut PLpgSQL_execstate) {
    let entry: *mut SimpleEcontextStackEntry;

    /*
     * Create an EState for evaluation of simple expressions, if there's not
     * one already in the current transaction.  The EState is made a child of
     * TopTransactionContext so it will have the right lifespan.
     *
     * Note that this path is never taken when beginning a DO block; the
     * required EState was already made by plpgsql_inline_handler.  However,
     * if the DO block executes COMMIT or ROLLBACK, then we'll come here and
     * make a shared EState to use for the rest of the DO block.  That's OK;
     * see the comments for shared_simple_eval_estate.  (Note also that a DO
     * block will continue to use its private cast hash table for the rest of
     * the block.  That's okay for now, but it might cause problems someday.)
     */
    if (*estate).simple_eval_estate.is_null() {
        let oldcontext: MemoryContext;

        if shared_simple_eval_estate.is_null() {
            oldcontext = MemoryContextSwitchTo(TopTransactionContext);
            shared_simple_eval_estate = CreateExecutorState();
            MemoryContextSwitchTo(oldcontext);
        }
        (*estate).simple_eval_estate = shared_simple_eval_estate;
    }

    /*
     * Likewise for the simple-expression resource owner.
     */
    if (*estate).simple_eval_resowner.is_null() {
        if shared_simple_eval_resowner.is_null() {
            shared_simple_eval_resowner = ResourceOwnerCreate(
                TopTransactionResourceOwner,
                c"PL/pgSQL simple expressions".as_ptr(),
            );
        }
        (*estate).simple_eval_resowner = shared_simple_eval_resowner;
    }

    /*
     * Create a child econtext for the current function.
     */
    (*estate).eval_econtext = CreateExprContext((*estate).simple_eval_estate);

    /*
     * Make a stack entry so we can clean up the econtext at subxact end.
     * Stack entries are kept in TopTransactionContext for simplicity.
     */
    entry = MemoryContextAlloc(TopTransactionContext, size_of::<SimpleEcontextStackEntry>())
        as *mut SimpleEcontextStackEntry;

    (*entry).stack_econtext = (*estate).eval_econtext;
    (*entry).xact_subxid = GetCurrentSubTransactionId();

    (*entry).next = simple_econtext_stack;
    simple_econtext_stack = entry;
}

/*
 * plpgsql_destroy_econtext --- destroy function's econtext
 *
 * We check that it matches the top stack entry, and destroy the stack
 * entry along with the context.
 */
unsafe fn plpgsql_destroy_econtext(estate: *mut PLpgSQL_execstate) {
    let next: *mut SimpleEcontextStackEntry;

    Assert!(!simple_econtext_stack.is_null());
    Assert!((*simple_econtext_stack).stack_econtext == (*estate).eval_econtext);

    next = (*simple_econtext_stack).next;
    pfree(simple_econtext_stack as *mut c_void);
    simple_econtext_stack = next;

    FreeExprContext((*estate).eval_econtext, true);
    (*estate).eval_econtext = null_mut();
}

/*
 * plpgsql_xact_cb --- post-transaction-commit-or-abort cleanup
 *
 * If a simple-expression EState was created in the current transaction,
 * it has to be cleaned up.  The same for the simple-expression resowner.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* arg, as in the C */
pub unsafe extern "C" fn plpgsql_xact_cb(event: XactEvent, arg: *mut c_void) {
    /*
     * If we are doing a clean transaction shutdown, free the EState and tell
     * the resowner to release whatever plancache references it has, so that
     * all remaining resources will be released correctly.  (We don't need to
     * actually delete the resowner here; deletion of the
     * TopTransactionResourceOwner will take care of that.)
     *
     * In an abort, we expect the regular abort recovery procedures to release
     * everything of interest, so just clear our pointers.
     */
    if event == XACT_EVENT_COMMIT
        || event == XACT_EVENT_PARALLEL_COMMIT
        || event == XACT_EVENT_PREPARE
    {
        simple_econtext_stack = null_mut();

        if !shared_simple_eval_estate.is_null() {
            FreeExecutorState(shared_simple_eval_estate);
        }
        shared_simple_eval_estate = null_mut();
        if !shared_simple_eval_resowner.is_null() {
            ReleaseAllPlanCacheRefsInOwner(shared_simple_eval_resowner);
        }
        shared_simple_eval_resowner = null_mut();
    } else if event == XACT_EVENT_ABORT || event == XACT_EVENT_PARALLEL_ABORT {
        simple_econtext_stack = null_mut();
        shared_simple_eval_estate = null_mut();
        shared_simple_eval_resowner = null_mut();
    }
}

/*
 * plpgsql_subxact_cb --- post-subtransaction-commit-or-abort cleanup
 *
 * Make sure any simple-expression econtexts created in the current
 * subtransaction get cleaned up.  We have to do this explicitly because
 * no other code knows which econtexts belong to which level of subxact.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* parentSubid and arg, as in the C */
pub unsafe extern "C" fn plpgsql_subxact_cb(
    event: SubXactEvent,
    mySubid: SubTransactionId,
    parentSubid: SubTransactionId,
    arg: *mut c_void,
) {
    if event == SUBXACT_EVENT_COMMIT_SUB || event == SUBXACT_EVENT_ABORT_SUB {
        while !simple_econtext_stack.is_null() && (*simple_econtext_stack).xact_subxid == mySubid {
            let next: *mut SimpleEcontextStackEntry;

            FreeExprContext(
                (*simple_econtext_stack).stack_econtext,
                event == SUBXACT_EVENT_COMMIT_SUB,
            );
            next = (*simple_econtext_stack).next;
            pfree(simple_econtext_stack as *mut c_void);
            simple_econtext_stack = next;
        }
    }
}

/*
 * assign_simple_var --- assign a new value to any VAR datum.
 *
 * This should be the only mechanism for assignment to simple variables,
 * lest we do the release of the old value incorrectly (not to mention
 * the detoasting business).
 */
unsafe fn assign_simple_var(
    estate: *mut PLpgSQL_execstate,
    var: *mut PLpgSQL_var,
    mut newvalue: Datum,
    isnull: bool,
    mut freeable: bool,
) {
    Assert!((*var).dtype == PLPGSQL_DTYPE_VAR || (*var).dtype == PLPGSQL_DTYPE_PROMISE);

    /*
     * In non-atomic contexts, we do not want to store TOAST pointers in
     * variables, because such pointers might become stale after a commit.
     * Forcibly detoast in such cases.  We don't want to detoast (flatten)
     * expanded objects, however; those should be OK across a transaction
     * boundary since they're just memory-resident objects.  (Elsewhere in
     * this module, operations on expanded records likewise need to request
     * detoasting of record fields when !estate->atomic.  Expanded arrays are
     * not a problem since all array entries are always detoasted.)
     */
    if !(*estate).atomic
        && !isnull
        && (*(*var).datatype).typlen as c_int == -1
        && VARATT_IS_EXTERNAL_NON_EXPANDED(DatumGetPointer(newvalue))
    {
        let oldcxt: MemoryContext;
        let detoasted: Datum;

        /*
         * Do the detoasting in the eval_mcontext to avoid long-term leakage
         * of whatever memory toast fetching might leak.  Then we have to copy
         * the detoasted datum to the function's main context, which is a
         * pain, but there's little choice.
         */
        oldcxt = MemoryContextSwitchTo(get_eval_mcontext(estate));
        detoasted = PointerGetDatum(detoast_external_attr(
            DatumGetPointer(newvalue) as *mut varlena
        ));
        MemoryContextSwitchTo(oldcxt);
        /* Now's a good time to not leak the input value if it's freeable */
        if freeable {
            pfree(DatumGetPointer(newvalue));
        }
        /* Once we copy the value, it's definitely freeable */
        newvalue = datumCopy(detoasted, false, -1);
        freeable = true;
        /* Can't clean up eval_mcontext here, but it'll happen before long */
    }

    /* Free the old value if needed */
    if (*var).freeval {
        if DatumIsReadWriteExpandedObject((*var).value, (*var).isnull, (*(*var).datatype).typlen) {
            DeleteExpandedObject((*var).value);
        } else {
            pfree(DatumGetPointer((*var).value));
        }
    }
    /* Assign new value to datum */
    (*var).value = newvalue;
    (*var).isnull = isnull;
    (*var).freeval = freeable;

    /*
     * If it's a promise variable, then either we just assigned the promised
     * value, or the user explicitly assigned an overriding value.  Either
     * way, cancel the promise.
     */
    (*var).promise = PLPGSQL_PROMISE_NONE;
}

/*
 * free old value of a text variable and assign new value from C string
 */
unsafe fn assign_text_var(
    estate: *mut PLpgSQL_execstate,
    var: *mut PLpgSQL_var,
    str: *const c_char,
) {
    assign_simple_var(estate, var, CStringGetTextDatum(str), false, true);
}

/*
 * assign_record_var --- assign a new value to any REC datum.
 */
unsafe fn assign_record_var(
    estate: *mut PLpgSQL_execstate,
    rec: *mut PLpgSQL_rec,
    erh: *mut ExpandedRecordHeader,
) {
    Assert!((*rec).dtype == PLPGSQL_DTYPE_REC);

    /* Transfer new record object into datum_context */
    TransferExpandedRecord(erh, (*estate).datum_context);

    /* Free the old value ... */
    if !(*rec).erh.is_null() {
        DeleteExpandedObject(ExpandedRecordGetDatum((*rec).erh));
    }

    /* ... and install the new */
    (*rec).erh = erh;
}

/*
 * exec_eval_using_params --- evaluate params of USING clause
 *
 * The result data structure is created in the stmt_mcontext, and should
 * be freed by resetting that context.
 */
unsafe fn exec_eval_using_params(
    estate: *mut PLpgSQL_execstate,
    params: *mut List,
) -> ParamListInfo {
    let paramLI: ParamListInfo;
    let nargs: c_int;
    let stmt_mcontext: MemoryContext;
    let mut oldcontext: MemoryContext;
    let mut i: c_int;
    let mut lc: *mut ListCell;

    /* Fast path for no parameters: we can just return NULL */
    if params.is_null() {
        return null_mut();
    }

    nargs = list_length(params);
    stmt_mcontext = get_stmt_mcontext(estate);
    oldcontext = MemoryContextSwitchTo(stmt_mcontext);
    paramLI = makeParamList(nargs);
    MemoryContextSwitchTo(oldcontext);

    i = 0;
    foreach!(lc, params, {
        let param: *mut PLpgSQL_expr = *lfirst(lc) as *mut PLpgSQL_expr;
        let prm: *mut ParamExternData =
            (&raw mut (*paramLI).params as *mut ParamExternData).add(i as usize);
        let mut ppdtypmod: int32 = 0; /* uninitialized in the C */

        /*
         * Always mark params as const, since we only use the result with
         * one-shot plans.
         */
        (*prm).pflags = PARAM_FLAG_CONST as uint16;

        (*prm).value = exec_eval_expr(
            estate,
            param,
            &raw mut (*prm).isnull,
            &raw mut (*prm).ptype,
            &raw mut ppdtypmod,
        );

        oldcontext = MemoryContextSwitchTo(stmt_mcontext);

        if (*prm).ptype == UNKNOWNOID as Oid {
            /*
             * Treat 'unknown' parameters as text, since that's what most
             * people would expect.  The SPI functions can coerce unknown
             * constants in a more intelligent way, but not unknown Params.
             * This code also takes care of copying into the right context.
             * Note we assume 'unknown' has the representation of C-string.
             */
            (*prm).ptype = TEXTOID as Oid;
            if !(*prm).isnull {
                (*prm).value = CStringGetTextDatum(DatumGetCString((*prm).value));
            }
        }
        /* pass-by-ref non null values must be copied into stmt_mcontext */
        else if !(*prm).isnull {
            let mut typLen: int16 = 0; /* uninitialized in the C */
            let mut typByVal: bool = false; /* uninitialized in the C */

            get_typlenbyval((*prm).ptype, &raw mut typLen, &raw mut typByVal);
            if !typByVal {
                (*prm).value = datumCopy((*prm).value, typByVal, typLen as c_int);
            }
        }

        MemoryContextSwitchTo(oldcontext);

        exec_eval_cleanup(estate);

        i += 1;
    });

    paramLI
}

/*
 * Open portal for dynamic query
 *
 * Caution: this resets the stmt_mcontext at exit.  We might eventually need
 * to move that responsibility to the callers, but currently no caller needs
 * to have statement-lifetime temp data that survives past this, so it's
 * simpler to do it here.
 */
unsafe fn exec_dynquery_with_params(
    estate: *mut PLpgSQL_execstate,
    dynquery: *mut PLpgSQL_expr,
    params: *mut List,
    portalname: *const c_char,
    cursorOptions: c_int,
) -> Portal {
    pg_func!(exec_dynquery_with_params);
    let portal: Portal;
    let query: Datum;
    let mut isnull: bool = false; /* uninitialized in the C */
    let mut restype: Oid = InvalidOid; /* uninitialized in the C */
    let mut restypmod: int32 = 0; /* uninitialized in the C */
    let mut querystr: *mut c_char;
    let mut options: SPIParseOpenOptions = zeroed(); /* uninitialized in the C */
    let stmt_mcontext: MemoryContext = get_stmt_mcontext(estate);

    /*
     * Evaluate the string expression after the EXECUTE keyword. Its result is
     * the querystring we have to execute.
     */
    query = exec_eval_expr(
        estate,
        dynquery,
        &raw mut isnull,
        &raw mut restype,
        &raw mut restypmod,
    );
    if isnull {
        ereport!(
            ERROR,
            errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
            errmsg!("query string argument of EXECUTE is null")
        );
    }

    /* Get the C-String representation */
    querystr = convert_value_to_string(estate, query, restype);

    /* copy it into the stmt_mcontext before we clean up */
    querystr = MemoryContextStrdup(stmt_mcontext, querystr);

    exec_eval_cleanup(estate);

    /*
     * Open an implicit cursor for the query.  We use SPI_cursor_parse_open
     * even when there are no params, because this avoids making and freeing
     * one copy of the plan.
     */
    memset(
        &raw mut options as *mut c_void,
        0,
        size_of::<SPIParseOpenOptions>(),
    );
    options.params = exec_eval_using_params(estate, params);
    options.cursorOptions = cursorOptions;
    options.read_only = (*estate).readonly_func;

    portal = SPI_cursor_parse_open(portalname, querystr, &raw const options);

    if portal.is_null() {
        elog!(
            ERROR,
            "could not open implicit cursor for query \"%s\": %s",
            querystr,
            SPI_result_code_string(SPI_result)
        );
    }

    /* Release transient data */
    MemoryContextReset(stmt_mcontext);

    portal
}

/*
 * Return a formatted string with information about an expression's parameters,
 * or NULL if the expression does not take any parameters.
 * The result is in the eval_mcontext.
 */
unsafe fn format_expr_params(
    estate: *mut PLpgSQL_execstate,
    expr: *const PLpgSQL_expr,
) -> *mut c_char {
    let mut paramno: c_int;
    let mut dno: c_int;
    let mut paramstr: StringInfoData = zeroed(); /* uninitialized in the C */
    let oldcontext: MemoryContext;

    if (*expr).paramnos.is_null() {
        return null_mut();
    }

    oldcontext = MemoryContextSwitchTo(get_eval_mcontext(estate));

    initStringInfo(&raw mut paramstr);
    paramno = 0;
    dno = -1;
    /* (Port: the C's while ((dno = bms_next_member(...)) >= 0).) */
    loop {
        dno = bms_next_member((*expr).paramnos, dno);
        if dno < 0 {
            break;
        }

        let mut paramdatum: Datum = 0; /* uninitialized in the C */
        let mut paramtypeid: Oid = InvalidOid; /* uninitialized in the C */
        let mut paramisnull: bool = false; /* uninitialized in the C */
        let mut paramtypmod: int32 = 0; /* uninitialized in the C */
        let curvar: *mut PLpgSQL_var;

        curvar = *(*estate).datums.add(dno as usize) as *mut PLpgSQL_var;

        exec_eval_datum(
            estate,
            curvar as *mut PLpgSQL_datum,
            &raw mut paramtypeid,
            &raw mut paramtypmod,
            &raw mut paramdatum,
            &raw mut paramisnull,
        );

        appendStringInfo!(
            &raw mut paramstr,
            "%s%s = ",
            if paramno > 0 {
                c", ".as_ptr()
            } else {
                c"".as_ptr()
            },
            (*curvar).refname
        );

        if paramisnull {
            appendStringInfoString(&raw mut paramstr, c"NULL".as_ptr());
        } else {
            appendStringInfoStringQuoted(
                &raw mut paramstr,
                convert_value_to_string(estate, paramdatum, paramtypeid),
                -1,
            );
        }

        paramno += 1;
    }

    MemoryContextSwitchTo(oldcontext);

    paramstr.data
}

/*
 * Return a formatted string with information about the parameter values,
 * or NULL if there are no parameters.
 * The result is in the eval_mcontext.
 */
unsafe fn format_preparedparamsdata(
    estate: *mut PLpgSQL_execstate,
    paramLI: ParamListInfo,
) -> *mut c_char {
    let mut paramno: c_int;
    let mut paramstr: StringInfoData = zeroed(); /* uninitialized in the C */
    let oldcontext: MemoryContext;

    if paramLI.is_null() {
        return null_mut();
    }

    oldcontext = MemoryContextSwitchTo(get_eval_mcontext(estate));

    initStringInfo(&raw mut paramstr);
    paramno = 0;
    while paramno < (*paramLI).numParams {
        let prm: *mut ParamExternData =
            (&raw mut (*paramLI).params as *mut ParamExternData).add(paramno as usize);

        /*
         * Note: for now, this is only used on ParamListInfos produced by
         * exec_eval_using_params(), so we don't worry about invoking the
         * paramFetch hook or skipping unused parameters.
         */
        appendStringInfo!(
            &raw mut paramstr,
            "%s$%d = ",
            if paramno > 0 {
                c", ".as_ptr()
            } else {
                c"".as_ptr()
            },
            paramno + 1
        );

        if (*prm).isnull {
            appendStringInfoString(&raw mut paramstr, c"NULL".as_ptr());
        } else {
            appendStringInfoStringQuoted(
                &raw mut paramstr,
                convert_value_to_string(estate, (*prm).value, (*prm).ptype),
                -1,
            );
        }
        paramno += 1;
    }

    MemoryContextSwitchTo(oldcontext);

    paramstr.data
}
