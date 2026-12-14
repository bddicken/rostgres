/*-------------------------------------------------------------------------
 *
 * execSRF.c
 *	  Routines implementing the API for set-returning functions
 *
 * This file serves nodeFunctionscan.c and nodeProjectSet.c, providing
 * common code for calling set-returning functions according to the
 * ReturnSetInfo API.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/execSRF.rs
 *
 * Ported from execSRF.c.
 *
 *-------------------------------------------------------------------------
 */

#![allow(non_snake_case)]

use core::ffi::{c_int, c_short, c_ulong, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(ExecInitTableFunctionResult(_, _, _));
pg_check_decl!(ExecMakeTableFunctionResult(_, _, _, _, _));
pg_check_decl!(ExecInitFunctionResultSet(_, _, _));
pg_check_decl!(ExecMakeFunctionResultSet(_, _, _, _, _));

/*
 * PERF: pgstat_init_function_usage() and pgstat_end_function_usage(), for
 * the calls made once per row here.  When the function's calls are not
 * counted (pgstat_track_functions <= flinfo->fn_stats: always for a
 * built-in function, and for any function with track_functions = none, the
 * default), pgstat_init_function_usage() only sets fcu->fs to NULL and
 * returns, and pgstat_end_function_usage() returns at once on that NULL.
 * The same two tests are made here, and the functions called only when
 * they have more to do, so that each row saves two calls.
 */
#[inline(always)]
unsafe fn pgstat_init_function_usage_fast(
    fcinfo: FunctionCallInfo,
    fcu: *mut PgStat_FunctionCallUsage,
) {
    if pgstat_track_functions <= (*(*fcinfo).flinfo).fn_stats as c_int {
        /* stats not wanted */
        (*fcu).fs = null_mut();
        return;
    }
    pgstat_init_function_usage(fcinfo, fcu);
}

/* PERF: see pgstat_init_function_usage_fast() */
#[inline(always)]
unsafe fn pgstat_end_function_usage_fast(fcu: *mut PgStat_FunctionCallUsage, finalize: bool) {
    /* stats not wanted? */
    if (*fcu).fs.is_null() {
        return;
    }
    pgstat_end_function_usage(fcu, finalize);
}

/*
 * Prepare function call in FROM (ROWS FROM) for execution.
 *
 * This is used by nodeFunctionscan.c.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitTableFunctionResult(
    expr: *mut Expr,
    econtext: *mut ExprContext,
    parent: *mut PlanState,
) -> *mut SetExprState {
    let state: *mut SetExprState = makeNode::<SetExprState>(T_SetExprState);

    (*state).funcReturnsSet = false;
    (*state).expr = expr;
    (*state).func.fn_oid = InvalidOid;

    /*
     * Normally the passed expression tree will be a FuncExpr, since the
     * grammar only allows a function call at the top level of a table
     * function reference.  However, if the function doesn't return set then
     * the planner might have replaced the function call via constant-folding
     * or inlining.  So if we see any other kind of expression node, execute
     * it via the general ExecEvalExpr() code.  That code path will not
     * support set-returning functions buried in the expression, though.
     */
    if IsA(expr, T_FuncExpr) {
        let func: *mut FuncExpr = expr as *mut FuncExpr;

        (*state).funcReturnsSet = (*func).funcretset;
        (*state).args = ExecInitExprList((*func).args, parent);

        init_sexpr(
            (*func).funcid,
            (*func).inputcollid,
            expr,
            state,
            parent,
            (*econtext).ecxt_per_query_memory,
            (*func).funcretset,
            false,
        );
    } else {
        (*state).elidedFuncState = ExecInitExpr(expr, parent);
    }

    state
}

/*
 *		ExecMakeTableFunctionResult
 *
 * Evaluate a table function, producing a materialized result in a Tuplestore
 * object.
 *
 * This is used by nodeFunctionscan.c.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecMakeTableFunctionResult(
    setexpr: *mut SetExprState,
    econtext: *mut ExprContext,
    argContext: MemoryContext,
    expectedDesc: TupleDesc,
    randomAccess: bool,
) -> *mut Tuplestorestate {
    pg_func!(ExecMakeTableFunctionResult);
    let mut tupstore: *mut Tuplestorestate = null_mut();
    let mut tupdesc: TupleDesc = null_mut();
    let funcrettype: Oid;
    let returnsTuple: bool;
    let mut returnsSet: bool = false;
    let fcinfo: FunctionCallInfo;
    let mut fcusage: MaybeUninit<PgStat_FunctionCallUsage> = MaybeUninit::uninit();
    let mut rsinfo: ReturnSetInfo = core::mem::zeroed(); /* uninitialized in the C */
    let mut tmptup: HeapTupleData = core::mem::zeroed(); /* uninitialized in the C */
    let callerContext: MemoryContext;
    let mut first_time: bool = true;

    /*
     * Execute per-tablefunc actions in appropriate context.
     *
     * The FunctionCallInfo needs to live across all the calls to a
     * ValuePerCall function, so it can't be allocated in the per-tuple
     * context. Similarly, the function arguments need to be evaluated in a
     * context that is longer lived than the per-tuple context: The argument
     * values would otherwise disappear when we reset that context in the
     * inner loop.  As the caller's CurrentMemoryContext is typically a
     * query-lifespan context, we don't want to leak memory there.  We require
     * the caller to pass a separate memory context that can be used for this,
     * and can be reset each time through to avoid bloat.
     */
    MemoryContextReset(argContext);
    callerContext = MemoryContextSwitchTo(argContext);

    funcrettype = exprType((*setexpr).expr as *mut Node);

    returnsTuple = type_is_rowtype(funcrettype);

    /*
     * Prepare a resultinfo node for communication.  We always do this even if
     * not expecting a set result, so that we can pass expectedDesc.  In the
     * generic-expression case, the expression doesn't actually get to see the
     * resultinfo, but set it up anyway because we use some of the fields as
     * our own state variables.
     */
    rsinfo.type_ = T_ReturnSetInfo;
    rsinfo.econtext = econtext;
    rsinfo.expectedDesc = expectedDesc;
    rsinfo.allowedModes =
        (SFRM_ValuePerCall | SFRM_Materialize | SFRM_Materialize_Preferred) as c_int;
    if randomAccess {
        rsinfo.allowedModes |= SFRM_Materialize_Random as c_int;
    }
    rsinfo.returnMode = SFRM_ValuePerCall;
    /* isDone is filled below */
    rsinfo.setResult = null_mut();
    rsinfo.setDesc = null_mut();

    fcinfo = palloc(SizeForFunctionCallInfo(list_length((*setexpr).args))) as FunctionCallInfo;

    /* the label the C's "goto no_function_result" jumps to is after this block */
    'no_function_result: {
        /*
         * Normally the passed expression tree will be a SetExprState, since the
         * grammar only allows a function call at the top level of a table
         * function reference.  However, if the function doesn't return set then
         * the planner might have replaced the function call via constant-folding
         * or inlining.  So if we see any other kind of expression node, execute
         * it via the general ExecEvalExpr() code; the only difference is that we
         * don't get a chance to pass a special ReturnSetInfo to any functions
         * buried in the expression.
         */
        if (*setexpr).elidedFuncState.is_null() {
            /*
             * This path is similar to ExecMakeFunctionResultSet.
             */
            returnsSet = (*setexpr).funcReturnsSet;
            InitFunctionCallInfoData(
                fcinfo,
                &raw mut (*setexpr).func,
                list_length((*setexpr).args) as c_short,
                (*(*setexpr).fcinfo).fncollation,
                null_mut(),
                &raw mut rsinfo as *mut Node,
            );
            /* evaluate the function's argument list */
            Assert!(CurrentMemoryContext == argContext);
            ExecEvalFuncArgs(fcinfo, (*setexpr).args, econtext);

            /*
             * If function is strict, and there are any NULL arguments, skip
             * calling the function and act like it returned NULL (or an empty
             * set, in the returns-set case).
             */
            if (*setexpr).func.fn_strict {
                let mut i: c_int;

                i = 0;
                while i < (*fcinfo).nargs as c_int {
                    if (*(*fcinfo).args.as_mut_ptr().add(i as usize)).isnull {
                        break 'no_function_result;
                    }
                    i += 1;
                }
            }
        } else {
            /* Treat setexpr as a generic expression */
            InitFunctionCallInfoData(fcinfo, null_mut(), 0, InvalidOid, null_mut(), null_mut());
        }

        /*
         * Switch to short-lived context for calling the function or expression.
         */
        MemoryContextSwitchTo((*econtext).ecxt_per_tuple_memory);

        /*
         * Loop to handle the ValuePerCall protocol (which is also the same
         * behavior needed in the generic ExecEvalExpr path).
         */
        loop {
            let result: Datum;

            CHECK_FOR_INTERRUPTS();

            /*
             * Reset per-tuple memory context before each call of the function or
             * expression. This cleans up any local memory the function may leak
             * when called.
             */
            ResetExprContext(econtext);

            /* Call the function or expression one time */
            if (*setexpr).elidedFuncState.is_null() {
                pgstat_init_function_usage_fast(fcinfo, fcusage.as_mut_ptr()); /* PERF: see there */

                (*fcinfo).isnull = false;
                rsinfo.isDone = ExprSingleResult;
                result = FunctionCallInvoke(fcinfo);

                pgstat_end_function_usage_fast(
                    fcusage.as_mut_ptr(),
                    rsinfo.isDone != ExprMultipleResult,
                );
            } else {
                result = ExecEvalExpr(
                    (*setexpr).elidedFuncState,
                    econtext,
                    &raw mut (*fcinfo).isnull,
                );
                rsinfo.isDone = ExprSingleResult;
            }

            /* Which protocol does function want to use? */
            if rsinfo.returnMode == SFRM_ValuePerCall {
                /*
                 * Check for end of result set.
                 */
                if rsinfo.isDone == ExprEndResult {
                    break;
                }

                /*
                 * If first time through, build tuplestore for result.  For a
                 * scalar function result type, also make a suitable tupdesc.
                 */
                if first_time {
                    let oldcontext: MemoryContext =
                        MemoryContextSwitchTo((*econtext).ecxt_per_query_memory);

                    tupstore = tuplestore_begin_heap(randomAccess, false, work_mem);
                    rsinfo.setResult = tupstore;
                    if !returnsTuple {
                        tupdesc = CreateTemplateTupleDesc(1);
                        TupleDescInitEntry(
                            tupdesc,
                            1 as AttrNumber,
                            c"column".as_ptr(),
                            funcrettype,
                            -1,
                            0,
                        );
                        TupleDescFinalize(tupdesc);
                        rsinfo.setDesc = tupdesc;
                    }
                    MemoryContextSwitchTo(oldcontext);
                }

                /*
                 * Store current resultset item.
                 */
                if returnsTuple {
                    if !(*fcinfo).isnull {
                        let td: HeapTupleHeader = DatumGetHeapTupleHeader(result);

                        if tupdesc.is_null() {
                            let oldcontext: MemoryContext =
                                MemoryContextSwitchTo((*econtext).ecxt_per_query_memory);

                            /*
                             * This is the first non-NULL result from the
                             * function.  Use the type info embedded in the
                             * rowtype Datum to look up the needed tupdesc.  Make
                             * a copy for the query.
                             */
                            tupdesc = lookup_rowtype_tupdesc_copy(
                                HeapTupleHeaderGetTypeId(td),
                                HeapTupleHeaderGetTypMod(td),
                            );
                            rsinfo.setDesc = tupdesc;
                            MemoryContextSwitchTo(oldcontext);
                        } else {
                            /*
                             * Verify all later returned rows have same subtype;
                             * necessary in case the type is RECORD.
                             */
                            if HeapTupleHeaderGetTypeId(td) != (*tupdesc).tdtypeid
                                || HeapTupleHeaderGetTypMod(td) != (*tupdesc).tdtypmod
                            {
                                ereport!(
                                    ERROR,
                                    errcode(ERRCODE_DATATYPE_MISMATCH),
                                    errmsg!(
                                        "rows returned by function are not all of the same row type"
                                    )
                                );
                            }
                        }

                        if (*tupdesc).tdtypeid != RECORDOID as Oid {
                            /*
                             * If it's not a record type, check that the datum and
                             * the tupledesc are still compatible.
                             *
                             * We do that here because after tuplestore_puttuple()
                             * we don't have the necessary information anymore.
                             * Right now tuplestore_puttuple() doesn't have the
                             * tupledesc and thus can't perform this check.
                             *
                             * Note that this would not protect against problems
                             * if the tupledesc could change across rows (we'd
                             * leave differently shaped tuples in the tuplestore,
                             * causing problems on retrieval), but the descriptor
                             * luckily can't change.
                             *
                             * Because of the version normalization in
                             * DatumGetHeapTupleHeader(), the tuple has to be
                             * marked as a datum, and because this is the !=
                             * RECORDOID branch, it should be versioned. For now
                             * just Assert() that that is the case.
                             */
                            Assert!(HeapTupleHeaderIsVersionedDatum(td));
                            if HeapTupleHeaderIsVersionedDatum(td) {
                                heap_datum_check(td, tupdesc);
                            }
                        }

                        /*
                         * tuplestore_puttuple needs a HeapTuple not a bare
                         * HeapTupleHeader, but it doesn't need all the fields.
                         */
                        tmptup.t_len = HeapTupleHeaderGetDatumLength(td);
                        tmptup.t_data = td;

                        tuplestore_puttuple(tupstore, &raw mut tmptup);
                    } else {
                        /*
                         * NULL result from a tuple-returning function; expand it
                         * to a row of all nulls.  We rely on the expectedDesc to
                         * form such rows.  (Note: this would be problematic if
                         * tuplestore_putvalues saved the tdtypeid/tdtypmod from
                         * the provided descriptor, since that might not match
                         * what we get from the function itself.  But it doesn't.)
                         */
                        let natts: c_int = (*expectedDesc).natts;
                        let nullflags: *mut bool;

                        nullflags =
                            palloc((natts as usize).wrapping_mul(size_of::<bool>())) as *mut bool;
                        memset(
                            nullflags as *mut c_void,
                            true as c_int,
                            (natts as usize).wrapping_mul(size_of::<bool>()),
                        );
                        tuplestore_putvalues(tupstore, expectedDesc, null_mut(), nullflags);
                    }
                } else {
                    /* Scalar-type case: just store the function result */
                    tuplestore_putvalues(
                        tupstore,
                        tupdesc,
                        &raw const result,
                        &raw const (*fcinfo).isnull,
                    );
                }

                /*
                 * Are we done?
                 */
                if rsinfo.isDone != ExprMultipleResult {
                    break;
                }

                /*
                 * Check that set-returning functions were properly declared.
                 * (Note: for historical reasons, we don't complain if a non-SRF
                 * returns ExprEndResult; that's treated as returning NULL.)
                 */
                if !returnsSet {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_E_R_I_E_SRF_PROTOCOL_VIOLATED),
                        errmsg!("table-function protocol for value-per-call mode was not followed")
                    );
                }
            } else if rsinfo.returnMode == SFRM_Materialize {
                /* check we're on the same page as the function author */
                if !first_time || rsinfo.isDone != ExprSingleResult || !returnsSet {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_E_R_I_E_SRF_PROTOCOL_VIOLATED),
                        errmsg!("table-function protocol for materialize mode was not followed")
                    );
                }
                /* Done evaluating the set result */
                break;
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_E_R_I_E_SRF_PROTOCOL_VIOLATED),
                    errmsg!(
                        "unrecognized table-function returnMode: %d",
                        rsinfo.returnMode as c_int
                    )
                );
            }

            first_time = false;
        }
    }

    /* no_function_result: */

    /*
     * If we got nothing from the function (ie, an empty-set or NULL result),
     * we have to create the tuplestore to return, and if it's a
     * non-set-returning function then insert a single all-nulls row.  As
     * above, we depend on the expectedDesc to manufacture the dummy row.
     */
    if rsinfo.setResult.is_null() {
        let oldcontext: MemoryContext = MemoryContextSwitchTo((*econtext).ecxt_per_query_memory);

        tupstore = tuplestore_begin_heap(randomAccess, false, work_mem);
        rsinfo.setResult = tupstore;
        MemoryContextSwitchTo(oldcontext);

        if !returnsSet {
            let natts: c_int = (*expectedDesc).natts;
            let nullflags: *mut bool;

            nullflags = palloc((natts as usize).wrapping_mul(size_of::<bool>())) as *mut bool;
            memset(
                nullflags as *mut c_void,
                true as c_int,
                (natts as usize).wrapping_mul(size_of::<bool>()),
            );
            tuplestore_putvalues(tupstore, expectedDesc, null_mut(), nullflags);
        }
    }

    /*
     * If function provided a tupdesc, cross-check it.  We only really need to
     * do this for functions returning RECORD, but might as well do it always.
     */
    if !rsinfo.setDesc.is_null() {
        tupledesc_match(expectedDesc, rsinfo.setDesc);

        /*
         * If it is a dynamically-allocated TupleDesc, free it: it is
         * typically allocated in a per-query context, so we must avoid
         * leaking it across multiple usages.
         */
        if (*rsinfo.setDesc).tdrefcount == -1 {
            FreeTupleDesc(rsinfo.setDesc);
        }
    }

    MemoryContextSwitchTo(callerContext);

    /* All done, pass back the tuplestore */
    rsinfo.setResult
}

/*
 * Prepare targetlist SRF function call for execution.
 *
 * This is used by nodeProjectSet.c.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitFunctionResultSet(
    expr: *mut Expr,
    econtext: *mut ExprContext,
    parent: *mut PlanState,
) -> *mut SetExprState {
    pg_func!(ExecInitFunctionResultSet);
    let state: *mut SetExprState = makeNode::<SetExprState>(T_SetExprState);

    (*state).funcReturnsSet = true;
    (*state).expr = expr;
    (*state).func.fn_oid = InvalidOid;

    /*
     * Initialize metadata.  The expression node could be either a FuncExpr or
     * an OpExpr.
     */
    if IsA(expr, T_FuncExpr) {
        let func: *mut FuncExpr = expr as *mut FuncExpr;

        (*state).args = ExecInitExprList((*func).args, parent);
        init_sexpr(
            (*func).funcid,
            (*func).inputcollid,
            expr,
            state,
            parent,
            (*econtext).ecxt_per_query_memory,
            true,
            true,
        );
    } else if IsA(expr, T_OpExpr) {
        let op: *mut OpExpr = expr as *mut OpExpr;

        (*state).args = ExecInitExprList((*op).args, parent);
        init_sexpr(
            (*op).opfuncid,
            (*op).inputcollid,
            expr,
            state,
            parent,
            (*econtext).ecxt_per_query_memory,
            true,
            true,
        );
    } else {
        elog!(ERROR, "unrecognized node type: %d", nodeTag(expr) as c_int);
    }

    /* shouldn't get here unless the selected function returns set */
    Assert!((*state).func.fn_retset);

    state
}

/*
 *		ExecMakeFunctionResultSet
 *
 * Evaluate the arguments to a set-returning function and then call the
 * function itself.  The argument expressions may not contain set-returning
 * functions (the planner is supposed to have separated evaluation for those).
 *
 * This should be called in a short-lived (per-tuple) context, argContext
 * needs to live until all rows have been returned (i.e. *isDone set to
 * ExprEndResult or ExprSingleResult).
 *
 * This is used by nodeProjectSet.c.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecMakeFunctionResultSet(
    fcache: *mut SetExprState,
    econtext: *mut ExprContext,
    argContext: MemoryContext,
    isNull: *mut bool,
    isDone: *mut ExprDoneCond,
) -> Datum {
    pg_func!(ExecMakeFunctionResultSet);
    let mut arguments: *mut List;
    let mut result: Datum;
    let mut fcinfo: FunctionCallInfo;
    let mut fcusage: MaybeUninit<PgStat_FunctionCallUsage> = MaybeUninit::uninit();
    let mut rsinfo: ReturnSetInfo = core::mem::zeroed(); /* uninitialized in the C */
    let mut callit: bool;
    let mut i: c_int;

    'restart: loop {
        /* Guard against stack overflow due to overly complex expressions */
        check_stack_depth();

        /*
         * If a previous call of the function returned a set result in the form of
         * a tuplestore, continue reading rows from the tuplestore until it's
         * empty.
         */
        if !(*fcache).funcResultStore.is_null() {
            let slot: *mut TupleTableSlot = (*fcache).funcResultSlot;
            let oldContext: MemoryContext;
            let foundTup: bool;

            /*
             * Have to make sure tuple in slot lives long enough, otherwise
             * clearing the slot could end up trying to free something already
             * freed.
             */
            oldContext = MemoryContextSwitchTo((*slot).tts_mcxt);
            foundTup = tuplestore_gettupleslot(
                (*fcache).funcResultStore,
                true,
                false,
                (*fcache).funcResultSlot,
            );
            MemoryContextSwitchTo(oldContext);

            if foundTup {
                *isDone = ExprMultipleResult;
                if (*fcache).funcReturnsTuple {
                    /* We must return the whole tuple as a Datum. */
                    *isNull = false;
                    return ExecFetchSlotHeapTupleDatum((*fcache).funcResultSlot);
                } else {
                    /* Extract the first column and return it as a scalar. */
                    return slot_getattr((*fcache).funcResultSlot, 1, isNull);
                }
            }
            /* Exhausted the tuplestore, so clean up */
            ExecReleaseTuplestoreResult(fcache);
            *isDone = ExprEndResult;
            *isNull = true;
            return 0 as Datum;
        }

        /*
         * arguments is a list of expressions to evaluate before passing to the
         * function manager.  We skip the evaluation if it was already done in the
         * previous call (ie, we are continuing the evaluation of a set-valued
         * function).  Otherwise, collect the current argument values into fcinfo.
         *
         * The arguments have to live in a context that lives at least until all
         * rows from this SRF have been returned, otherwise ValuePerCall SRFs
         * would reference freed memory after the first returned row.
         */
        fcinfo = (*fcache).fcinfo;
        arguments = (*fcache).args;
        if !(*fcache).setArgsValid {
            let oldContext: MemoryContext = MemoryContextSwitchTo(argContext);

            ExecEvalFuncArgs(fcinfo, arguments, econtext);
            MemoryContextSwitchTo(oldContext);
        } else {
            /* Reset flag (we may set it again below) */
            (*fcache).setArgsValid = false;
        }

        /*
         * Now call the function, passing the evaluated parameter values.
         */

        /* Prepare a resultinfo node for communication. */
        (*fcinfo).resultinfo = &raw mut rsinfo as *mut Node;
        rsinfo.type_ = T_ReturnSetInfo;
        rsinfo.econtext = econtext;
        rsinfo.expectedDesc = (*fcache).funcResultDesc;
        rsinfo.allowedModes = (SFRM_ValuePerCall | SFRM_Materialize) as c_int;
        /* note we do not set SFRM_Materialize_Random or _Preferred */
        rsinfo.returnMode = SFRM_ValuePerCall;
        /* isDone is filled below */
        rsinfo.setResult = null_mut();
        rsinfo.setDesc = null_mut();

        /*
         * If function is strict, and there are any NULL arguments, skip calling
         * the function.
         */
        callit = true;
        if (*fcache).func.fn_strict {
            i = 0;
            while i < (*fcinfo).nargs as c_int {
                if (*(*fcinfo).args.as_mut_ptr().add(i as usize)).isnull {
                    callit = false;
                    break;
                }
                i += 1;
            }
        }

        if callit {
            pgstat_init_function_usage_fast(fcinfo, fcusage.as_mut_ptr()); /* PERF: see there */

            (*fcinfo).isnull = false;
            rsinfo.isDone = ExprSingleResult;
            result = FunctionCallInvoke(fcinfo);
            *isNull = (*fcinfo).isnull;
            *isDone = rsinfo.isDone;

            pgstat_end_function_usage_fast(
                fcusage.as_mut_ptr(),
                rsinfo.isDone != ExprMultipleResult,
            );
        } else {
            /* for a strict SRF, result for NULL is an empty set */
            result = 0 as Datum;
            *isNull = true;
            *isDone = ExprEndResult;
        }

        /* Which protocol does function want to use? */
        if rsinfo.returnMode == SFRM_ValuePerCall {
            if *isDone != ExprEndResult {
                /*
                 * Save the current argument values to re-use on the next call.
                 */
                if *isDone == ExprMultipleResult {
                    (*fcache).setArgsValid = true;
                    /* Register cleanup callback if we didn't already */
                    if !(*fcache).shutdown_reg {
                        RegisterExprContextCallback(
                            econtext,
                            Some(ShutdownSetExpr),
                            PointerGetDatum(fcache),
                        );
                        (*fcache).shutdown_reg = true;
                    }
                }
            }
        } else if rsinfo.returnMode == SFRM_Materialize {
            /* check we're on the same page as the function author */
            if rsinfo.isDone != ExprSingleResult {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_E_R_I_E_SRF_PROTOCOL_VIOLATED),
                    errmsg!("table-function protocol for materialize mode was not followed")
                );
            }
            if !rsinfo.setResult.is_null() {
                /* prepare to return values from the tuplestore */
                ExecPrepareTuplestoreResult(fcache, econtext, rsinfo.setResult, rsinfo.setDesc);
                /* loop back to top to start returning from tuplestore */
                continue 'restart;
            }
            /* if setResult was left null, treat it as empty set */
            *isDone = ExprEndResult;
            *isNull = true;
            result = 0 as Datum;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_E_R_I_E_SRF_PROTOCOL_VIOLATED),
                errmsg!(
                    "unrecognized table-function returnMode: %d",
                    rsinfo.returnMode as c_int
                )
            );
        }

        return result;
    }
}

/*
 * init_sexpr - initialize a SetExprState node during first use
 */
#[allow(clippy::too_many_arguments)]
unsafe fn init_sexpr(
    foid: Oid,
    input_collation: Oid,
    node: *mut Expr,
    sexpr: *mut SetExprState,
    parent: *mut PlanState,
    sexprCxt: MemoryContext,
    allowSRF: bool,
    needDescForSRF: bool,
) {
    pg_func!(init_sexpr);
    let aclresult: AclResult;
    let numargs: usize = list_length((*sexpr).args) as usize;

    /* Check permission to call function */
    aclresult = object_aclcheck(
        ProcedureRelationId as Oid,
        foid,
        GetUserId(),
        ACL_EXECUTE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_FUNCTION, get_func_name(foid));
    }
    InvokeFunctionExecuteHook(foid);

    /*
     * Safety check on nargs.  Under normal circumstances this should never
     * fail, as parser should check sooner.  But possibly it might fail if
     * server has been compiled with FUNC_MAX_ARGS smaller than some functions
     * declared in pg_proc?
     */
    if list_length((*sexpr).args) > FUNC_MAX_ARGS {
        ereport!(
            ERROR,
            errcode(ERRCODE_TOO_MANY_ARGUMENTS),
            errmsg_plural!(
                "cannot pass more than %d argument to a function",
                "cannot pass more than %d arguments to a function",
                FUNC_MAX_ARGS as c_ulong,
                FUNC_MAX_ARGS
            )
        );
    }

    /* Set up the primary fmgr lookup information */
    fmgr_info_cxt(foid, &raw mut (*sexpr).func, sexprCxt);
    fmgr_info_set_expr((*sexpr).expr as *mut Node, &raw mut (*sexpr).func);

    /*
     * Initialize the function call parameter struct as well.
     *
     * numargs is a size_t; SizeForFunctionCallInfo's twin takes an int, and
     * the check above keeps numargs at most FUNC_MAX_ARGS, so the size is the
     * one the C computes in size_t.
     */
    (*sexpr).fcinfo = palloc(SizeForFunctionCallInfo(numargs as c_int)) as FunctionCallInfo;
    InitFunctionCallInfoData(
        (*sexpr).fcinfo,
        &raw mut (*sexpr).func,
        numargs as c_short,
        input_collation,
        null_mut(),
        null_mut(),
    );

    /* If function returns set, check if that's allowed by caller */
    if (*sexpr).func.fn_retset && !allowSRF {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("set-valued function called in context that cannot accept a set"),
            if !parent.is_null() {
                executor_errposition((*parent).state, exprLocation(node as *mut Node))
            } else {
                0
            }
        );
    }

    /* Otherwise, caller should have marked the sexpr correctly */
    Assert!((*sexpr).func.fn_retset == (*sexpr).funcReturnsSet);

    /* If function returns set, prepare expected tuple descriptor */
    if (*sexpr).func.fn_retset && needDescForSRF {
        let functypclass: TypeFuncClass;
        let mut funcrettype: Oid = InvalidOid; /* filled by get_expr_result_type */
        let mut tupdesc: TupleDesc = null_mut(); /* filled by get_expr_result_type */
        let oldcontext: MemoryContext;

        functypclass = get_expr_result_type(
            (*sexpr).func.fn_expr,
            &raw mut funcrettype,
            &raw mut tupdesc,
        );

        /* Must save tupdesc in sexpr's context */
        oldcontext = MemoryContextSwitchTo(sexprCxt);

        if functypclass == TYPEFUNC_COMPOSITE || functypclass == TYPEFUNC_COMPOSITE_DOMAIN {
            /* Composite data type, e.g. a table's row type */
            Assert!(!tupdesc.is_null());
            /* Must copy it out of typcache for safety */
            (*sexpr).funcResultDesc = CreateTupleDescCopy(tupdesc);
            (*sexpr).funcReturnsTuple = true;
        } else if functypclass == TYPEFUNC_SCALAR {
            /* Base data type, i.e. scalar */
            tupdesc = CreateTemplateTupleDesc(1);
            TupleDescInitEntry(tupdesc, 1 as AttrNumber, null_mut(), funcrettype, -1, 0);
            TupleDescFinalize(tupdesc);
            (*sexpr).funcResultDesc = tupdesc;
            (*sexpr).funcReturnsTuple = false;
        } else if functypclass == TYPEFUNC_RECORD {
            /* This will work if function doesn't need an expectedDesc */
            (*sexpr).funcResultDesc = null_mut();
            (*sexpr).funcReturnsTuple = true;
        } else {
            /* Else, we will fail if function needs an expectedDesc */
            (*sexpr).funcResultDesc = null_mut();
        }

        MemoryContextSwitchTo(oldcontext);
    } else {
        (*sexpr).funcResultDesc = null_mut();
    }

    /* Initialize additional state */
    (*sexpr).funcResultStore = null_mut();
    (*sexpr).funcResultSlot = null_mut();
    (*sexpr).shutdown_reg = false;
}

/*
 * callback function in case a SetExprState needs to be shut down before it
 * has been run to completion
 */
unsafe extern "C" fn ShutdownSetExpr(arg: Datum) {
    let sexpr: *mut SetExprState =
        castNode::<SetExprState, _>(T_SetExprState, DatumGetPointer(arg));

    /* Release any open tuplestore */
    ExecReleaseTuplestoreResult(sexpr);

    /*
     * If each invocation of the function can return a different row type,
     * ExecReleaseTuplestoreResult will have already dropped the slot.  If
     * not, we must clear it here.
     */
    if !(*sexpr).funcResultSlot.is_null() {
        ExecClearTuple((*sexpr).funcResultSlot);
    }

    /* Clear any active set-argument state */
    (*sexpr).setArgsValid = false;

    /* execUtils will deregister the callback... */
    (*sexpr).shutdown_reg = false;
}

/*
 * Evaluate arguments for a function.
 */
unsafe fn ExecEvalFuncArgs(
    fcinfo: FunctionCallInfo,
    argList: *mut List,
    econtext: *mut ExprContext,
) {
    let mut i: c_int;
    let mut arg: *mut ListCell;

    i = 0;
    foreach!(arg, argList, {
        let argstate: *mut ExprState = *lfirst(arg) as *mut ExprState;

        (*(*fcinfo).args.as_mut_ptr().add(i as usize)).value = ExecEvalExpr(
            argstate,
            econtext,
            &raw mut (*(*fcinfo).args.as_mut_ptr().add(i as usize)).isnull,
        );
        i += 1;
    });

    Assert!(i == (*fcinfo).nargs as c_int);
}

/*
 *		ExecPrepareTuplestoreResult
 *
 * Subroutine for ExecMakeFunctionResultSet: prepare to extract rows from a
 * tuplestore function result.  We must set up a funcResultSlot (unless
 * already done in a previous call cycle) and verify that the function
 * returned the expected tuple descriptor.
 */
unsafe fn ExecPrepareTuplestoreResult(
    sexpr: *mut SetExprState,
    econtext: *mut ExprContext,
    resultStore: *mut Tuplestorestate,
    resultDesc: TupleDesc,
) {
    pg_func!(ExecPrepareTuplestoreResult);
    /*
     * Any previous result must have been released.  In particular, a slot not
     * built from funcResultDesc must not survive to be reused here.
     */
    Assert!((*sexpr).funcResultStore.is_null());
    Assert!(!(*sexpr).funcResultDesc.is_null() || (*sexpr).funcResultSlot.is_null());

    (*sexpr).funcResultStore = resultStore;

    if (*sexpr).funcResultSlot.is_null() {
        /* Create a slot so we can read data out of the tuplestore */
        let slotDesc: TupleDesc;
        let oldcontext: MemoryContext;

        oldcontext = MemoryContextSwitchTo((*sexpr).func.fn_mcxt);

        /*
         * If we were not able to determine the result rowtype from context,
         * and the function didn't return a tupdesc, we have to fail.
         */
        if !(*sexpr).funcResultDesc.is_null() {
            slotDesc = (*sexpr).funcResultDesc;
        } else if !resultDesc.is_null() {
            /* don't assume resultDesc is long-lived */
            slotDesc = CreateTupleDescCopy(resultDesc);
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "function returning setof record called in context that cannot accept type record"
                )
            );
            /* slotDesc = NULL;	keep compiler quiet */
        }

        (*sexpr).funcResultSlot = MakeSingleTupleTableSlot(slotDesc, &raw const TTSOpsMinimalTuple);
        MemoryContextSwitchTo(oldcontext);
    }

    /*
     * If function provided a tupdesc, cross-check it.  We only really need to
     * do this for functions returning RECORD, but might as well do it always.
     */
    if !resultDesc.is_null() {
        if !(*sexpr).funcResultDesc.is_null() {
            tupledesc_match((*sexpr).funcResultDesc, resultDesc);
        }

        /*
         * If it is a dynamically-allocated TupleDesc, free it: it is
         * typically allocated in a per-query context, so we must avoid
         * leaking it across multiple usages.
         */
        if (*resultDesc).tdrefcount == -1 {
            FreeTupleDesc(resultDesc);
        }
    }

    /* Register cleanup callback if we didn't already */
    if !(*sexpr).shutdown_reg {
        RegisterExprContextCallback(econtext, Some(ShutdownSetExpr), PointerGetDatum(sexpr));
        (*sexpr).shutdown_reg = true;
    }
}

/*
 *		ExecReleaseTuplestoreResult
 *
 * Release a tuplestore function result set up by ExecPrepareTuplestoreResult,
 * if any.
 */
unsafe fn ExecReleaseTuplestoreResult(sexpr: *mut SetExprState) {
    /*
     * A slot built from a per-invocation record descriptor describes only
     * this materialized result and owns a private copy of its descriptor.
     * Drop it with the tuplestore so the next invocation builds a slot from
     * its own result descriptor.
     */
    if !(*sexpr).funcResultSlot.is_null() && (*sexpr).funcResultDesc.is_null() {
        let slotDesc: TupleDesc = (*(*sexpr).funcResultSlot).tts_tupleDescriptor;

        ExecDropSingleTupleTableSlot((*sexpr).funcResultSlot);
        (*sexpr).funcResultSlot = null_mut();

        /*
         * The slot's descriptor is not reference counted, so we have to free
         * the memory manually.
         */
        FreeTupleDesc(slotDesc);
    }

    if !(*sexpr).funcResultStore.is_null() {
        tuplestore_end((*sexpr).funcResultStore);
    }
    (*sexpr).funcResultStore = null_mut();
}

/*
 * Check that function result tuple type (src_tupdesc) matches or can
 * be considered to match what the query expects (dst_tupdesc). If
 * they don't match, ereport.
 *
 * We really only care about number of attributes and data type.
 * Also, we can ignore type mismatch on columns that are dropped in the
 * destination type, so long as the physical storage matches.  This is
 * helpful in some cases involving out-of-date cached plans.
 */
unsafe fn tupledesc_match(dst_tupdesc: TupleDesc, src_tupdesc: TupleDesc) {
    pg_func!(tupledesc_match);
    let mut i: c_int;

    if (*dst_tupdesc).natts != (*src_tupdesc).natts {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!("function return row and query-specified return row do not match"),
            errdetail_plural!(
                "Returned row contains %d attribute, but query expects %d.",
                "Returned row contains %d attributes, but query expects %d.",
                (*src_tupdesc).natts as c_ulong,
                (*src_tupdesc).natts,
                (*dst_tupdesc).natts
            )
        );
    }

    i = 0;
    while i < (*dst_tupdesc).natts {
        let dattr: Form_pg_attribute = TupleDescAttr(dst_tupdesc, i);
        let sattr: Form_pg_attribute = TupleDescAttr(src_tupdesc, i);

        if IsBinaryCoercible((*sattr).atttypid, (*dattr).atttypid) {
            i += 1;
            continue; /* no worries */
        }
        if !(*dattr).attisdropped {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!("function return row and query-specified return row do not match"),
                errdetail!(
                    "Returned type %s at ordinal position %d, but query expects %s.",
                    format_type_be((*sattr).atttypid),
                    i + 1,
                    format_type_be((*dattr).atttypid)
                )
            );
        }

        if (*dattr).attlen != (*sattr).attlen || (*dattr).attalign != (*sattr).attalign {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!("function return row and query-specified return row do not match"),
                errdetail!(
                    "Physical storage mismatch on dropped attribute at ordinal position %d.",
                    i + 1
                )
            );
        }
        i += 1;
    }
}
